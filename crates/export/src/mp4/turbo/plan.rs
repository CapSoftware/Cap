use cap_enc_ffmpeg::h264::DEFAULT_KEYFRAME_INTERVAL_SECS;
use cap_project::ProjectConfiguration;
use std::ops::Range;

const MAX_WORKERS: usize = 8;
const WAVES: usize = 6;
const STATEFUL_MIN_CHUNK_SECS: u32 = 6;
const MIN_MOOV_RESERVE: u64 = 128 * 1024;
const MOOV_BYTES_PER_FRAME: u64 = 80;
const MOOV_BYTES_PER_SEC: u64 = 512;
const MOOV_BASE_BYTES: u64 = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TurboPlan {
    pub chunks: Vec<Range<u32>>,
    pub workers: usize,
    pub threads: usize,
}

/// Frames between keyframes in every export encoder. Chunk starts on this
/// grid make later chunks begin on the same keyframe positions a standard
/// export produces.
pub(crate) fn gop_frames(fps: u32) -> u32 {
    fps.max(1)
        .saturating_mul(DEFAULT_KEYFRAME_INTERVAL_SECS)
        .max(1)
}

fn split_by_units(total_frames: u32, unit: u32, count: usize) -> Vec<Range<u32>> {
    let units = total_frames.div_ceil(unit.max(1)).max(1) as usize;
    let count = count.clamp(1, units);
    let boundary = |index: usize| -> u32 {
        let unit_index = index as u64 * units as u64 / count as u64;
        (unit_index * u64::from(unit)).min(u64::from(total_frames)) as u32
    };
    (0..count)
        .map(|index| {
            let start = boundary(index);
            let end = if index + 1 == count {
                total_frames
            } else {
                boundary(index + 1)
            };
            start..end
        })
        .collect()
}

/// Picks an alignment unit that still leaves at least `count` units when a
/// caller asks for a chunk count the GOP grid is too coarse for.
fn requested_unit(total_frames: u32, fps: u32, count: usize) -> u32 {
    let gop = gop_frames(fps);
    for unit in [gop, fps.max(1), 1] {
        if total_frames.div_ceil(unit) as usize >= count {
            return unit;
        }
    }
    1
}

fn requested_chunks(total_frames: u32, fps: u32, requested: usize) -> Vec<Range<u32>> {
    let count = requested.clamp(1, total_frames.max(1) as usize);
    if count <= 1 {
        return std::iter::once(0..total_frames).collect();
    }
    let unit = requested_unit(total_frames, fps, count);
    split_by_units(total_frames, unit, count)
}

pub(crate) fn plan(
    total_frames: u32,
    fps: u32,
    cores: usize,
    requested: Option<usize>,
    stateful_preroll: bool,
) -> TurboPlan {
    if total_frames == 0 {
        return TurboPlan {
            chunks: std::iter::once(0..0).collect(),
            workers: 1,
            threads: 1,
        };
    }
    let cores = cores.max(1);
    let gop = gop_frames(fps);
    if let Some(requested) = requested {
        let chunks = requested_chunks(total_frames, fps, requested);
        let workers = chunks.len().clamp(1, MAX_WORKERS);
        let threads = (cores / workers).max(1);
        return TurboPlan {
            chunks,
            workers,
            threads,
        };
    }

    let worker_limit = (cores / 2).clamp(1, MAX_WORKERS);
    if worker_limit <= 1 || total_frames < gop {
        return TurboPlan {
            chunks: std::iter::once(0..total_frames).collect(),
            workers: 1,
            threads: cores,
        };
    }

    let units = total_frames.div_ceil(gop) as usize;
    let min_chunk_frames = if stateful_preroll {
        fps.max(1).saturating_mul(STATEFUL_MIN_CHUNK_SECS).max(gop)
    } else {
        gop
    };
    let min_chunks = total_frames.div_ceil(min_chunk_frames).max(1) as usize;
    let target = min_chunks.clamp(1, worker_limit * WAVES);
    let units_per_chunk = units.div_ceil(target).max(1);
    let mut chunks = split_by_units(total_frames, gop, units.div_ceil(units_per_chunk).max(1));
    if chunks.len() > 1
        && chunks
            .last()
            .is_some_and(|last| last.len() < gop as usize / 2)
    {
        chunks.pop();
        if let Some(previous) = chunks.last_mut() {
            previous.end = total_frames;
        }
    }
    let workers = chunks.len().min(worker_limit).max(1);
    let threads = (cores / workers).max(1);
    TurboPlan {
        chunks,
        workers,
        threads,
    }
}

pub(crate) fn chunk_preroll(fps: u32, start: u32, stateful_preroll: bool) -> u32 {
    if stateful_preroll {
        super::preroll_frames(fps, start)
    } else {
        0
    }
}

/// Cross-frame state in the renderer lives in the camera background blur's
/// segmentation refiner (Light, Heavy and Remove); every other effect is a
/// pure function of the frame's timeline time.
pub(crate) fn requires_stateful_preroll(project: &ProjectConfiguration) -> bool {
    project.camera.background_blur.is_active() && project.requires_camera()
}

/// Bytes reserved at the front of an MP4 for the moov box so movenc writes
/// it before mdat without its faststart trailer shifting the whole payload.
/// The bound covers per-frame sample tables for video and audio plus two
/// interleave chunks per frame and B-frame composition offsets.
pub(crate) fn moov_reserve_bytes(total_frames: u32, fps: u32) -> u64 {
    let seconds = u64::from(total_frames) / u64::from(fps.max(1));
    let bytes = MOOV_BASE_BYTES
        + u64::from(total_frames) * MOOV_BYTES_PER_FRAME
        + seconds * MOOV_BYTES_PER_SEC;
    let rounded = bytes.div_ceil(4096) * 4096;
    rounded.max(MIN_MOOV_RESERVE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(chunks: &[Range<u32>], total: u32) {
        assert!(!chunks.is_empty());
        assert_eq!(chunks[0].start, 0);
        assert_eq!(chunks.last().unwrap().end, total);
        for pair in chunks.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
            assert!(!pair[0].is_empty());
        }
        assert!(!chunks.last().unwrap().is_empty());
    }

    #[test]
    fn auto_plan_covers_every_frame_in_gop_aligned_chunks() {
        for (total, fps, cores, stateful) in [
            (2312, 60, 10, false),
            (100, 30, 16, false),
            (720, 60, 10, false),
            (600, 30, 10, false),
            (216_000, 60, 10, false),
            (216_000, 60, 10, true),
            (60 * 7, 60, 16, false),
        ] {
            let plan = plan(total, fps, cores, None, stateful);
            covers(&plan.chunks, total);
            assert!(plan.chunks.len() <= plan.workers * WAVES);
            assert!(plan.workers >= 1 && plan.workers <= MAX_WORKERS);
            assert!(plan.threads >= 1 && plan.threads <= cores.max(1));
            if stateful || total >= gop_frames(fps) {
                let gop = gop_frames(fps);
                for chunk in &plan.chunks[..plan.chunks.len() - 1] {
                    assert_eq!(chunk.start % gop, 0);
                    assert_eq!(chunk.end % gop, 0);
                }
            }
        }
    }

    #[test]
    fn long_exports_use_work_stealing_chunks_beyond_workers() {
        let plan = plan(216_000, 60, 10, None, false);
        assert!(plan.workers <= MAX_WORKERS);
        assert!(plan.chunks.len() > plan.workers);
        assert!(plan.chunks.len() <= plan.workers * WAVES);
    }

    #[test]
    fn exports_shorter_than_a_gop_use_one_chunk_others_use_gop_chunks() {
        let single = |total| -> Vec<Range<u32>> { std::iter::once(0..total).collect() };
        assert_eq!(plan(119, 60, 16, None, false).chunks, single(119));
        assert_eq!(plan(60 * 7, 60, 16, None, false).chunks.len(), 4);
        assert_eq!(plan(60 * 7, 60, 16, Some(3), false).chunks.len(), 3);
        assert_eq!(plan(2, 60, 16, Some(3), false).chunks, vec![0..1, 1..2]);
        assert_eq!(plan(0, 60, 16, None, false).chunks, single(0));
    }

    #[test]
    fn requested_chunks_align_to_gop_or_the_finest_grid_that_fits() {
        let plan = plan(2312, 60, 10, Some(4), false);
        assert_eq!(plan.chunks.len(), 4);
        covers(&plan.chunks, 2312);
        for chunk in &plan.chunks[..3] {
            assert_eq!(chunk.start % 120, 0);
            assert_eq!(chunk.end % 120, 0);
        }
        let seconds = plan_seconds(100, 30, 3);
        assert_eq!(seconds.chunks, vec![0..30, 30..60, 60..100]);
        let frames = plan_seconds(7, 30, 4);
        assert_eq!(frames.chunks, vec![0..1, 1..3, 3..5, 5..7]);
    }

    fn plan_seconds(total: u32, fps: u32, requested: usize) -> TurboPlan {
        plan(total, fps, 10, Some(requested), false)
    }

    #[test]
    fn stateful_projects_prefer_chunks_worth_their_preroll() {
        let stateless = plan(3600, 60, 10, None, false);
        let stateful = plan(3600, 60, 10, None, true);
        assert!(stateless.chunks.len() > stateful.chunks.len());
        assert!(
            stateful
                .chunks
                .iter()
                .all(|chunk| chunk.len() >= 60 * 4 || chunk.end == 3600)
        );
        assert_eq!(chunk_preroll(60, 0, true), 0);
        assert_eq!(chunk_preroll(60, 1000, true), 30);
        assert_eq!(chunk_preroll(15, 1000, true), 16);
        assert_eq!(chunk_preroll(60, 1000, false), 0);
    }

    #[test]
    fn moov_reserve_covers_growing_tables_with_a_floor() {
        assert_eq!(moov_reserve_bytes(0, 60), MIN_MOOV_RESERVE);
        assert_eq!(moov_reserve_bytes(2, 60), MIN_MOOV_RESERVE);
        let short = moov_reserve_bytes(600, 60);
        let long = moov_reserve_bytes(216_000, 60);
        assert!(short >= MIN_MOOV_RESERVE);
        assert!(long > short * 100);
        assert_eq!(long % 4096, 0);
    }

    #[test]
    fn preroll_is_needed_only_for_active_camera_background_blur() {
        let mut project = ProjectConfiguration::default();
        assert!(!requires_stateful_preroll(&project));
        project.camera.background_blur.mode = cap_project::BackgroundBlurMode::Heavy;
        assert!(requires_stateful_preroll(&project));
        project.camera.hide = true;
        assert!(!requires_stateful_preroll(&project));
        project.camera.background_blur.mode = cap_project::BackgroundBlurMode::Off;
        project.camera.hide = false;
        assert!(!requires_stateful_preroll(&project));
    }
}
