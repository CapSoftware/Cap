use cap_project::{TimelineConfiguration, TimelineMarker, TimelineSegment};
use std::{
    collections::hash_map::DefaultHasher,
    error::Error,
    hash::{Hash, Hasher},
    hint::black_box,
    time::Instant,
};

fn main() -> Result<(), Box<dyn Error>> {
    println!("layout,clips,markers,ns_per_placement,fingerprint");
    for (layout, clips, count) in [
        ("ordered", 1, 1),
        ("ordered", 5, 5),
        ("ordered", 10, 10),
        ("ordered", 15, 15),
        ("ordered", 16, 16),
        ("ordered", 17, 17),
        ("ordered", 20, 20),
        ("ordered", 32, 32),
        ("ordered", 64, 64),
        ("ordered", 100, 100),
        ("ordered", 250, 250),
        ("ordered", 500, 500),
        ("ordered", 1_000, 500),
        ("ordered", 2_000, 1_000),
        ("ordered", 4_000, 2_000),
        ("sparse", 500, 500),
        ("clustered", 500, 500),
        ("fully-hidden", 500, 500),
        ("reordered", 500, 500),
        ("overlap", 500, 500),
        ("multiple", 500, 500),
    ] {
        let mut timeline: TimelineConfiguration =
            serde_json::from_str(r#"{"segments":[],"zoomSegments":[]}"#)?;
        timeline.segments = (0..clips)
            .map(|i| TimelineSegment {
                recording_clip: if layout == "multiple" { i % 2 } else { 0 },
                start: i as f64,
                end: i as f64 + if layout == "overlap" { 1.25 } else { 0.875 },
                timescale: [1.0, 0.5, 2.0][i as usize % 3],
                ..Default::default()
            })
            .collect();
        if layout == "reordered" {
            timeline.segments.reverse();
        }
        let markers: Vec<_> = (0..count)
            .map(|i| {
                let slot = i * 137 % count;
                let (index, offset) = match layout {
                    "sparse" => (slot, if i % 50 == 0 { 0.5 } else { 0.95 }),
                    "clustered" => (clips / 2 + slot % 4, 0.8 * slot as f64 / count as f64),
                    "fully-hidden" => (slot, 0.95),
                    _ => (slot * clips / count, if i % 8 == 7 { 0.95 } else { 0.5 }),
                };
                let clip = &timeline.segments[index as usize];
                TimelineMarker::new(clip.recording_clip, clip.start + offset)
            })
            .collect();
        let mut hash = DefaultHasher::new();
        let placed = timeline.place_markers(&markers);
        if layout == "fully-hidden" {
            assert_eq!(placed.capacity(), 0);
        }
        for marker in placed {
            marker.index.hash(&mut hash);
            marker.time.to_bits().hash(&mut hash);
        }
        let iterations = (500_000 / count)
            .min(100_000)
            .min(10_000_000 / (clips * count))
            .max(3);
        let started = Instant::now();
        for _ in 0..iterations {
            black_box(black_box(&timeline).place_markers(black_box(&markers)));
        }
        let ns = started.elapsed().as_nanos() as f64 / iterations as f64;
        println!("{layout},{clips},{count},{ns:.3},{}", hash.finish());
    }
    Ok(())
}
