use super::Segment;
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    sync::{Arc, OnceLock},
};

const INDEX_THRESHOLD: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct TrackSegments {
    segments: Vec<Segment>,
    lanes: OnceLock<Lanes>,
}

#[derive(Clone, Debug)]
enum Lanes {
    Ordered(u32),
    Mixed(Arc<HashMap<u32, Vec<Entry>>>),
}

#[derive(Debug)]
struct Entry {
    index: usize,
    prefix_end: f64,
    suffix_start: f64,
}

impl FromIterator<Segment> for TrackSegments {
    fn from_iter<T: IntoIterator<Item = Segment>>(segments: T) -> Self {
        Self {
            segments: segments.into_iter().collect(),
            lanes: OnceLock::new(),
        }
    }
}

impl Deref for TrackSegments {
    type Target = Vec<Segment>;

    fn deref(&self) -> &Self::Target {
        &self.segments
    }
}

impl DerefMut for TrackSegments {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.lanes = OnceLock::new();
        &mut self.segments
    }
}

impl TrackSegments {
    pub(crate) fn uses_index(&self) -> bool {
        self.len() >= INDEX_THRESHOLD
    }

    pub(crate) fn preview_trim(&mut self, boxes: &[(f64, f64)]) {
        self.update_clip_boxes(boxes, |_, bounds| bounds);
    }

    pub(crate) fn animate_trim_release(&mut self, from: &[(f64, f64)], eased: f64) {
        self.update_clip_boxes(from, |clip, (start, end)| {
            (
                start + (clip.start - start) * eased,
                end + (clip.end - end) * eased,
            )
        });
    }

    fn update_clip_boxes(
        &mut self,
        boxes: &[(f64, f64)],
        position: impl Fn(&Segment, (f64, f64)) -> (f64, f64),
    ) {
        let lane = self.first().map_or(0, |clip| clip.lane);
        let mut ordered = self.uses_index() && boxes.len() == self.len();
        let mut previous = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (clip, &bounds) in self.segments.iter_mut().zip(boxes) {
            let (start, end) = position(clip, bounds);
            ordered = ordered
                && clip.lane == lane
                && start <= end
                && previous.0 <= start
                && previous.1 <= end;
            clip.start = start;
            clip.end = end;
            previous = (start, end);
        }
        self.lanes = if ordered {
            OnceLock::from(Lanes::Ordered(lane))
        } else {
            OnceLock::new()
        };
    }

    fn lanes(&self) -> Option<&Lanes> {
        if !self.uses_index() {
            return None;
        }
        Some(self.lanes.get_or_init(|| {
            let lane = self[0].lane;
            if self.iter().all(|s| s.lane == lane && s.start <= s.end)
                && self
                    .windows(2)
                    .all(|pair| pair[0].start <= pair[1].start && pair[0].end <= pair[1].end)
            {
                return Lanes::Ordered(lane);
            }
            let mut lanes = HashMap::<u32, Vec<Entry>>::new();
            for (index, segment) in self.iter().enumerate() {
                let entries = lanes.entry(segment.lane).or_default();
                let (start, end) = if segment.start <= segment.end {
                    (segment.start, segment.end)
                } else {
                    (f64::NEG_INFINITY, f64::INFINITY)
                };
                entries.push(Entry {
                    index,
                    prefix_end: entries
                        .last()
                        .map_or(end, |previous| previous.prefix_end.max(end)),
                    suffix_start: start,
                });
            }
            // A drag can leave boxes out of time order. Monotone bounds let
            // us discard whole prefixes and suffixes without changing paint order.
            for entries in lanes.values_mut() {
                let mut earliest = f64::INFINITY;
                for entry in entries.iter_mut().rev() {
                    earliest = earliest.min(entry.suffix_start);
                    entry.suffix_start = earliest;
                }
            }
            Lanes::Mixed(Arc::new(lanes))
        }))
    }

    pub(super) fn has_lane(&self, lane: u32) -> bool {
        match self.lanes() {
            Some(Lanes::Ordered(single)) => *single == lane,
            Some(Lanes::Mixed(lanes)) => lanes.contains_key(&lane),
            None => self.iter().any(|segment| segment.lane == lane),
        }
    }

    #[inline]
    fn candidates(
        &self,
        lane: u32,
        before: impl Fn(f64) -> bool,
        after: impl Fn(f64) -> bool,
    ) -> (&[Entry], std::ops::Range<usize>) {
        match self.lanes() {
            None => (&[], 0..self.len()),
            Some(Lanes::Ordered(single)) if *single != lane => (&[], 0..0),
            Some(Lanes::Ordered(_)) => {
                let first = self.partition_point(|segment| before(segment.end));
                let count = self[first..].partition_point(|segment| !after(segment.start));
                (&[], first..first + count)
            }
            Some(Lanes::Mixed(lanes)) => {
                let entries = lanes.get(&lane).map_or(&[][..], Vec::as_slice);
                let first = entries.partition_point(|entry| before(entry.prefix_end));
                let rest = &entries[first..];
                let count = rest.partition_point(|entry| !after(entry.suffix_start));
                (&rest[..count], 0..0)
            }
        }
    }

    #[inline]
    pub(crate) fn in_range(
        &self,
        lane: u32,
        (start, end): (f64, f64),
    ) -> impl DoubleEndedIterator<Item = (usize, &Segment)> + Clone {
        let (entries, direct) = self.candidates(lane, |right| right < start, |left| left > end);
        let first = direct.start;
        self[direct]
            .iter()
            .enumerate()
            .filter(move |(_, segment)| {
                segment.lane == lane && segment.end >= start && segment.start <= end
            })
            .map(move |(index, segment)| (index + first, segment))
            .chain(
                entries
                    .iter()
                    .map(move |entry| (entry.index, &self[entry.index]))
                    .filter(move |(_, segment)| segment.end >= start && segment.start <= end),
            )
    }

    pub(crate) fn near_pointer(
        &self,
        lane: u32,
        x: f64,
        position: f64,
        secs_per_pixel: f64,
        reach: f64,
    ) -> impl DoubleEndedIterator<Item = usize> + Clone + '_ {
        // Compare in pixels in the same order as hit testing. Converting
        // x ± reach back to time can round a handle out of reach.
        let pixel = move |time: f64| (time - position) / secs_per_pixel;
        let valid = secs_per_pixel.is_finite() && secs_per_pixel > 0. && position.is_finite();
        let (entries, direct) = self.candidates(
            lane,
            move |end| valid && x - pixel(end) > reach,
            move |start| valid && pixel(start) - x > reach,
        );
        direct
            .filter(move |&index| self[index].lane == lane)
            .chain(entries.iter().map(|entry| entry.index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        editor_edits::{HANDLE_HIT_PX, hit_test, hit_test_track},
        editor_timeline::{SegmentDetail, TimelineModel, TrackKind, drawn_segments},
    };
    use std::{hint::black_box, time::Instant};

    fn masks(count: usize, lanes: u32) -> TrackSegments {
        (0..count)
            .map(|index| {
                let start = index as f64 * 0.5;
                Segment {
                    start,
                    end: start + f64::from(lanes) * 0.4,
                    lane: index as u32 % lanes,
                    detail: SegmentDetail::Mask { label: "Mask" },
                }
            })
            .collect()
    }

    #[test]
    fn indexed_windows_preserve_config_order_across_overlaps_and_reorders() {
        for count in [0, INDEX_THRESHOLD - 1, INDEX_THRESHOLD, 512] {
            let mut track = masks(count, 5);
            for (index, segment) in track.iter_mut().enumerate() {
                if index % 17 == 0 {
                    segment.end += 45.;
                }
                if index % 19 == 0 {
                    segment.start -= 30.;
                }
            }
            for chunk in track.chunks_mut(8) {
                chunk.reverse();
            }
            for lane in 0..6 {
                assert_eq!(
                    track.has_lane(lane),
                    track.iter().any(|segment| segment.lane == lane)
                );
                for tick in -10..530 {
                    let start = f64::from(tick) / 2.;
                    let end = start + f64::from(tick % 9).abs();
                    let actual: Vec<_> =
                        track.in_range(lane, (start, end)).map(|(i, _)| i).collect();
                    let expected: Vec<_> = track
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.lane == lane && s.end >= start && s.start <= end)
                        .map(|(i, _)| i)
                        .collect();
                    assert_eq!(actual, expected);
                }
            }
        }
    }

    #[test]
    fn trim_preview_and_release_are_ready_for_culling_before_the_first_query() {
        for count in [INDEX_THRESHOLD, 512] {
            let track = masks(count, 1);
            let mut boxes: Vec<_> = track.iter().map(|clip| (clip.start, clip.end)).collect();
            boxes[0].1 += 1.;
            for (start, end) in &mut boxes[1..] {
                *start += 1.;
                *end += 1.;
            }
            for warm in [false, true] {
                if warm {
                    assert!(track.has_lane(0));
                }
                let mut preview = track.clone();
                preview.preview_trim(&boxes);
                let mut release = track.clone();
                release.animate_trim_release(&boxes, 0.5);
                for (frame, expected) in [(&preview, 1), (&release, 2)] {
                    assert!(matches!(frame.lanes.get(), Some(Lanes::Ordered(0))));
                    assert!(frame.has_lane(0));
                    let hits: Vec<_> = frame.in_range(0, (1.6, 1.6)).map(|(i, _)| i).collect();
                    assert_eq!(hits, [expected]);
                }
                assert_eq!(track[1].start, 0.5);
            }
        }
    }

    #[test]
    fn unordered_trim_boxes_fall_back_to_exact_culling() {
        let mut track = masks(INDEX_THRESHOLD, 1);
        assert!(track.has_lane(0));
        let mut boxes: Vec<_> = track.iter().map(|clip| (clip.start, clip.end)).collect();
        boxes.swap(0, 63);
        track.preview_trim(&boxes);
        assert!(track.lanes.get().is_none());
        assert_eq!(
            track
                .in_range(0, (0.1, 0.1))
                .map(|(i, _)| i)
                .collect::<Vec<_>>(),
            [63]
        );
    }

    #[test]
    fn editing_a_cloned_track_only_invalidates_the_edited_index() {
        let track = masks(256, 1);
        let selected = |track: &TrackSegments| {
            track
                .in_range(0, (0., 0.))
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        };
        assert_eq!(selected(&track), [0]);
        let mut edited = track.clone();
        edited[0].lane = 4;
        edited[123].start = 0.;
        assert_eq!(selected(&edited), [123]);
        assert!(edited.has_lane(4));
        assert!(!track.has_lane(4));
        assert_eq!(selected(&track), [0]);
    }

    #[test]
    fn indexed_hits_match_full_passes_including_overhangs_and_clipped_keys() {
        let mut model = TimelineModel {
            mask: masks(256, 3),
            keyboard: masks(256, 1),
            clips: masks(256, 1),
            ..Default::default()
        };
        model.mask.swap(8, 42);
        model.mask[23].start = 0.;
        model.mask[8].end = 2.;
        model.mask[72].start = f64::NAN;
        for segment in model.keyboard.iter_mut() {
            segment.end += 0.5;
            segment.detail = SegmentDetail::Keyboard {
                text: "A".into(),
                typed: true,
                keys: Arc::from([]),
            };
        }
        for segment in model.clips.iter_mut() {
            segment.end += 0.1;
            segment.detail = SegmentDetail::Clip {
                name: "Clip".into(),
                source_start: 0.,
                source_duration: 0.5,
                timescale: 1.,
                muted: false,
                cursor_hidden: false,
                voice_eq: false,
                volume: 1.,
                recording_clip: 0,
                holds: Arc::from([]),
                transition_in: None,
            };
        }
        for kind in [TrackKind::Mask, TrackKind::Keyboard, TrackKind::Clip] {
            for scale in [0.001, 0.0125, 0.1] {
                let position = 9.1;
                let track = model.track(kind);
                let drawn = drawn_segments(kind, track, scale);
                for segment in drawn.iter().step_by(7) {
                    for edge in [segment.start, segment.end] {
                        let x = (edge - position) / scale;
                        for offset in [-HANDLE_HIT_PX, 0., HANDLE_HIT_PX] {
                            let x = x + offset;
                            assert_eq!(
                                hit_test_track(&model, kind, segment.lane, x, position, scale),
                                hit_test(&drawn, segment.lane, x, position, scale)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "cargo test --release bench_timeline_queries -- --ignored --nocapture"]
    fn bench_timeline_queries() {
        for (count, lanes) in [(32, 1), (10_000, 1), (10_000, 8)] {
            let model = TimelineModel {
                mask: masks(count, lanes),
                ..Default::default()
            };
            let track = &model.mask;
            let build = Instant::now();
            assert!(black_box(track).has_lane(0));
            let build = build.elapsed();
            let run = |indexed: bool| {
                let start = Instant::now();
                let mut checksum = 0;
                let mut hits = Vec::with_capacity(512);
                for step in 0..512 {
                    let left = f64::from(step) * if count < INDEX_THRESHOLD { 0.015 } else { 9.5 };
                    let right = left + 20.;
                    for lane in 0..lanes {
                        let indices = if indexed {
                            track
                                .in_range(lane, (left, right))
                                .map(|(i, _)| i)
                                .sum::<usize>()
                        } else {
                            track
                                .iter()
                                .enumerate()
                                .filter(|(_, s)| {
                                    s.lane == lane && s.end >= left && s.start <= right
                                })
                                .map(|(i, _)| i)
                                .sum()
                        };
                        checksum += black_box(indices);
                    }
                    let hit = if indexed {
                        hit_test_track(&model, TrackKind::Mask, step % lanes, 575., left, 0.015)
                    } else {
                        hit_test(
                            &drawn_segments(TrackKind::Mask, track, 0.015),
                            step % lanes,
                            575.,
                            left,
                            0.015,
                        )
                    };
                    hits.push(hit);
                }
                ((checksum, hits), start.elapsed())
            };
            let (expected, scan) = run(false);
            let (actual, indexed) = run(true);
            assert_eq!(expected, actual);
            println!(
                "{count} boxes, {lanes} lanes, 512 viewport and pointer queries: build {build:?}, scan {scan:?}, indexed {indexed:?}"
            );
        }
    }
}
