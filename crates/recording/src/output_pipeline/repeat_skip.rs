use std::time::Duration;

const SAMPLE_ROW_STEP: usize = 16;
const HASH_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const HASH_MUL: u64 = 0xBF58_476D_1CE4_E5B9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RepeatDecision {
    Encode,
    Hold,
}

#[derive(Debug)]
pub(crate) struct RepeatHold {
    interval: Duration,
    max_hold: Duration,
    last_encoded: Option<Duration>,
    hold_until: Option<Duration>,
    skipped: u64,
}

impl RepeatHold {
    pub(crate) fn new(frame_rate: u32, max_hold: Duration) -> Self {
        let fps = f64::from(frame_rate.max(1));
        let interval = Duration::from_secs_f64(1.0 / fps);
        Self {
            interval,
            max_hold: max_hold.max(interval),
            last_encoded: None,
            hold_until: None,
            skipped: 0,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn skipped(&self) -> u64 {
        self.skipped
    }

    pub(crate) fn hold_repeat(&mut self, timestamp: Duration) -> RepeatDecision {
        let Some(last) = self.last_encoded else {
            return RepeatDecision::Encode;
        };
        let end = timestamp.saturating_add(self.interval);
        if end.saturating_sub(last) > self.max_hold {
            return RepeatDecision::Encode;
        }
        self.hold_until = Some(self.hold_until.map_or(end, |held| held.max(end)));
        self.skipped += 1;
        RepeatDecision::Hold
    }

    pub(crate) fn encoded(&mut self, timestamp: Duration) {
        self.last_encoded = Some(timestamp);
        self.hold_until = None;
    }

    pub(crate) fn final_hold_end(&self) -> Option<Duration> {
        self.hold_until
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PictureKey {
    pub tag: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PlaneRef<'a> {
    pub data: &'a [u8],
    pub stride: usize,
    pub row_width: usize,
    pub rows: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PictureVerdict {
    Same,
    Changed,
    Unreadable,
}

#[derive(Debug, Default)]
struct Picture {
    key: Option<PictureKey>,
    sample_hash: u64,
    bytes: Vec<u8>,
}

#[derive(Debug, Default)]
pub(crate) struct PictureDeduper {
    last: Option<Picture>,
    scratch: Option<Picture>,
    pending_commit: bool,
}

impl PictureDeduper {
    pub(crate) fn observe<'a>(
        &mut self,
        key: PictureKey,
        planes: &[PlaneRef<'a>],
    ) -> PictureVerdict {
        self.pending_commit = false;
        if planes.is_empty() || key.width == 0 || key.height == 0 {
            return PictureVerdict::Unreadable;
        }
        for plane in planes {
            if plane.rows == 0
                || plane.row_width == 0
                || plane.row_width > plane.stride
                || plane
                    .stride
                    .checked_mul(plane.rows.saturating_sub(1))
                    .and_then(|offset| offset.checked_add(plane.row_width))
                    .is_none_or(|needed| needed > plane.data.len())
            {
                return PictureVerdict::Unreadable;
            }
        }

        let sample_hash = picture_hash(key, planes);
        if let Some(last) = &self.last
            && last.key == Some(key)
            && last.sample_hash == sample_hash
            && planes_match_bytes(planes, &last.bytes)
        {
            return PictureVerdict::Same;
        }

        let total: usize = planes
            .iter()
            .map(|plane| plane.row_width * plane.rows)
            .sum();
        let scratch = self.scratch.get_or_insert_with(Picture::default);
        scratch.key = Some(key);
        scratch.sample_hash = sample_hash;
        if scratch.bytes.len() != total {
            scratch.bytes.resize(total, 0);
        }
        let mut offset = 0;
        for plane in planes {
            for row in 0..plane.rows {
                let start = row * plane.stride;
                scratch.bytes[offset..offset + plane.row_width]
                    .copy_from_slice(&plane.data[start..start + plane.row_width]);
                offset += plane.row_width;
            }
        }
        self.pending_commit = true;
        PictureVerdict::Changed
    }

    pub(crate) fn commit(&mut self) {
        if !self.pending_commit {
            return;
        }
        self.pending_commit = false;
        let Some(candidate) = self.scratch.take() else {
            return;
        };
        let Some(previous) = self.last.replace(candidate) else {
            return;
        };
        self.scratch = Some(previous);
    }

    pub(crate) fn discard(&mut self) {
        self.pending_commit = false;
    }

    pub(crate) fn invalidate(&mut self) {
        self.pending_commit = false;
        self.last = None;
    }
}

fn planes_match_bytes(planes: &[PlaneRef<'_>], expected: &[u8]) -> bool {
    let total: usize = planes
        .iter()
        .map(|plane| plane.row_width * plane.rows)
        .sum();
    if expected.len() != total {
        return false;
    }
    let mut offset = 0;
    for plane in planes {
        for row in 0..plane.rows {
            let start = row * plane.stride;
            let actual = &plane.data[start..start + plane.row_width];
            if actual != &expected[offset..offset + plane.row_width] {
                return false;
            }
            offset += plane.row_width;
        }
    }
    true
}

fn picture_hash(key: PictureKey, planes: &[PlaneRef<'_>]) -> u64 {
    let mut hash = HASH_SEED ^ (u64::from(key.tag) << 32) ^ u64::from(key.width) << 16;
    hash = mix_u64(hash, (u64::from(key.height) << 32) | planes.len() as u64);
    for plane in planes {
        let last_row = plane.rows - 1;
        for row in (0..plane.rows)
            .step_by(SAMPLE_ROW_STEP)
            .chain((last_row % SAMPLE_ROW_STEP != 0).then_some(last_row))
        {
            let start = row * plane.stride;
            hash = hash_row(hash, &plane.data[start..start + plane.row_width]);
        }
    }
    hash
}

fn hash_row(mut hash: u64, row: &[u8]) -> u64 {
    let mut chunks = row.chunks_exact(8);
    for chunk in &mut chunks {
        let value = u64::from_le_bytes(chunk.try_into().expect("chunk is eight bytes"));
        hash = mix_u64(hash, value);
    }
    let remainder = chunks.remainder();
    if !remainder.is_empty() {
        let mut tail = [0u8; 8];
        tail[..remainder.len()].copy_from_slice(remainder);
        hash = mix_u64(hash, u64::from_le_bytes(tail));
    }
    mix_u64(hash, row.len() as u64)
}

fn mix_u64(hash: u64, value: u64) -> u64 {
    (hash ^ value)
        .wrapping_mul(HASH_MUL)
        .rotate_left(27)
        .wrapping_add(0x94D0_49BB_1331_11EB)
}

pub(crate) fn observe_ffmpeg_frame(
    deduper: &mut PictureDeduper,
    frame: &ffmpeg::frame::Video,
) -> PictureVerdict {
    use ffmpeg::format::Pixel;

    let width = frame.width();
    let height = frame.height();
    let format = frame.format();
    let (tag, planes) = match format {
        Pixel::BGRA | Pixel::RGBA => {
            let plane = PlaneRef {
                data: frame.data(0),
                stride: frame.stride(0),
                row_width: width as usize * 4,
                rows: height as usize,
            };
            (0x42, [Some(plane), None])
        }
        Pixel::UYVY422 | Pixel::YUYV422 => {
            let plane = PlaneRef {
                data: frame.data(0),
                stride: frame.stride(0),
                row_width: width as usize * 2,
                rows: height as usize,
            };
            (0x59, [Some(plane), None])
        }
        Pixel::NV12 => {
            let y = PlaneRef {
                data: frame.data(0),
                stride: frame.stride(0),
                row_width: width as usize,
                rows: height as usize,
            };
            let uv = PlaneRef {
                data: frame.data(1),
                stride: frame.stride(1),
                row_width: width as usize,
                rows: height.div_ceil(2) as usize,
            };
            (0x4E, [Some(y), Some(uv)])
        }
        Pixel::YUV420P | Pixel::YUVJ420P => {
            if frame.planes() < 3 {
                return PictureVerdict::Unreadable;
            }
            let y = PlaneRef {
                data: frame.data(0),
                stride: frame.stride(0),
                row_width: width as usize,
                rows: height as usize,
            };
            let u = PlaneRef {
                data: frame.data(1),
                stride: frame.stride(1),
                row_width: width.div_ceil(2) as usize,
                rows: height.div_ceil(2) as usize,
            };
            let v = PlaneRef {
                data: frame.data(2),
                stride: frame.stride(2),
                row_width: width.div_ceil(2) as usize,
                rows: height.div_ceil(2) as usize,
            };
            let key = PictureKey {
                tag: 0x34,
                width,
                height,
            };
            let planes = [y, u, v];
            return deduper.observe(key, &planes);
        }
        _ => return PictureVerdict::Unreadable,
    };
    let key = PictureKey { tag, width, height };
    let mut list = [PlaneRef {
        data: &[],
        stride: 0,
        row_width: 0,
        rows: 0,
    }; 2];
    let mut count = 0;
    for plane in planes.into_iter().flatten() {
        list[count] = plane;
        count += 1;
    }
    deduper.observe(key, &list[..count])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planes(data: &[u8], row_width: usize, rows: usize) -> Vec<PlaneRef<'_>> {
        vec![PlaneRef {
            data,
            stride: row_width,
            row_width,
            rows,
        }]
    }

    fn key() -> PictureKey {
        PictureKey {
            tag: 1,
            width: 8,
            height: 4,
        }
    }

    #[test]
    fn identical_pictures_are_recognised_until_committed() {
        let picture = vec![7u8; 32];
        let other = vec![8u8; 32];
        let mut deduper = PictureDeduper::default();
        assert_eq!(
            deduper.observe(key(), &planes(&picture, 8, 4)),
            PictureVerdict::Changed
        );
        deduper.commit();
        assert_eq!(
            deduper.observe(key(), &planes(&picture, 8, 4)),
            PictureVerdict::Same
        );
        assert_eq!(
            deduper.observe(key(), &planes(&other, 8, 4)),
            PictureVerdict::Changed
        );
        deduper.discard();
        assert_eq!(
            deduper.observe(key(), &planes(&other, 8, 4)),
            PictureVerdict::Changed
        );
        assert_eq!(
            deduper.observe(key(), &planes(&picture, 8, 4)),
            PictureVerdict::Same
        );
    }

    #[test]
    fn stride_padding_is_ignored_but_visible_changes_are_not() {
        let mut first = vec![0u8; 48];
        for row in 0..4 {
            first[row * 12..row * 12 + 8].fill(5);
        }
        let mut second = first.clone();
        for row in 0..4 {
            second[row * 12..row * 12 + 8].fill(5);
        }
        fn stride_plane(data: &[u8]) -> Vec<PlaneRef<'_>> {
            vec![PlaneRef {
                data,
                stride: 12,
                row_width: 8,
                rows: 4,
            }]
        }
        let mut deduper = PictureDeduper::default();
        assert_eq!(
            deduper.observe(key(), &stride_plane(&first)),
            PictureVerdict::Changed
        );
        deduper.commit();
        for row in 0..4 {
            second[row * 12 + 8..row * 12 + 12].fill(9);
        }
        assert_eq!(
            deduper.observe(key(), &stride_plane(&second)),
            PictureVerdict::Same
        );
        let mut third = second.clone();
        third[3 * 12 + 7] = 1;
        assert_eq!(
            deduper.observe(key(), &stride_plane(&third)),
            PictureVerdict::Changed
        );
    }

    #[test]
    fn change_in_a_sampled_out_row_still_reports_changed() {
        let first = vec![0u8; 20 * 8];
        let mut second = first.clone();
        second[3 * 8 + 2] = 9;
        let mut deduper = PictureDeduper::default();
        assert_eq!(
            deduper.observe(key(), &planes(&first, 8, 20)),
            PictureVerdict::Changed
        );
        deduper.commit();
        assert_eq!(
            deduper.observe(key(), &planes(&second, 8, 20)),
            PictureVerdict::Changed
        );
    }

    #[test]
    fn unreadable_planes_are_never_treated_as_repeats() {
        let mut deduper = PictureDeduper::default();
        let short = PlaneRef {
            data: &[0; 4],
            stride: 8,
            row_width: 8,
            rows: 4,
        };
        assert_eq!(deduper.observe(key(), &[short]), PictureVerdict::Unreadable);
        assert_eq!(deduper.observe(key(), &[]), PictureVerdict::Unreadable);
    }

    #[test]
    fn a_shrinking_picture_reuses_the_scratch_buffer_without_stale_bytes() {
        let big = vec![3u8; 8 * 4];
        let small = vec![3u8; 4 * 2];
        let small_key = PictureKey {
            tag: 1,
            width: 4,
            height: 2,
        };
        let mut deduper = PictureDeduper::default();
        assert_eq!(
            deduper.observe(key(), &planes(&big, 8, 4)),
            PictureVerdict::Changed
        );
        deduper.commit();
        assert_eq!(
            deduper.observe(small_key, &planes(&small, 4, 2)),
            PictureVerdict::Changed
        );
        deduper.commit();
        assert_eq!(
            deduper.observe(small_key, &planes(&small, 4, 2)),
            PictureVerdict::Same
        );
        assert_eq!(
            deduper.observe(key(), &planes(&big, 8, 4)),
            PictureVerdict::Changed
        );
    }

    #[test]
    fn hold_extends_until_cap_then_requires_a_refresh() {
        let mut hold = RepeatHold::new(25, Duration::from_millis(500));
        assert_eq!(
            hold.hold_repeat(Duration::from_millis(40)),
            RepeatDecision::Encode
        );
        hold.encoded(Duration::ZERO);
        assert_eq!(
            hold.hold_repeat(Duration::from_millis(40)),
            RepeatDecision::Hold
        );
        assert_eq!(hold.skipped(), 1);
        assert_eq!(hold.final_hold_end(), Some(Duration::from_millis(80)));
        assert_eq!(
            hold.hold_repeat(Duration::from_millis(400)),
            RepeatDecision::Hold
        );
        assert_eq!(hold.final_hold_end(), Some(Duration::from_millis(440)));
        assert_eq!(
            hold.hold_repeat(Duration::from_millis(500)),
            RepeatDecision::Encode
        );
        hold.encoded(Duration::from_millis(500));
        assert_eq!(hold.final_hold_end(), None);
        assert_eq!(
            hold.hold_repeat(Duration::from_millis(540)),
            RepeatDecision::Hold
        );
        assert_eq!(hold.final_hold_end(), Some(Duration::from_millis(580)));
    }
}
