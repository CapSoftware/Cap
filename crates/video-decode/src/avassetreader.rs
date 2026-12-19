use std::path::{Path, PathBuf};
use std::sync::Arc;

use cidre::{
    arc::{self, R},
    av::{self},
    cm,
    cv::{self},
    ns,
};
use ffmpeg::{codec as avcodec, format as avformat};
use tokio::runtime::Handle as TokioHandle;

#[derive(Clone)]
pub struct KeyframeIndex {
    keyframes: Vec<(u32, f64)>,
    sample_times: Vec<f64>,
    time_base: ffmpeg::Rational,
    fps: f64,
    duration_secs: f64,
    pixel_format: Option<cv::PixelFormat>,
    width: u32,
    height: u32,
}

fn ticks_to_secs(ticks: i64, time_base: ffmpeg::Rational) -> f64 {
    ticks as f64 * time_base.numerator() as f64 / time_base.denominator() as f64
}

const INDEX_COVERAGE_SLACK_SECS: f64 = 1.0;

const MAX_MOOV_BYTES: u64 = 64 * 1024 * 1024;
const MAX_INDEX_SAMPLES: usize = 50_000_000;

struct ContainerIndex {
    keyframes: Vec<(u32, f64)>,
    sample_times: Vec<f64>,
}

// FFmpeg selects the best stream, while AVAssetReader opens the first.
fn single_video_track(streams: impl Iterator<Item = ffmpeg::media::Type>) -> bool {
    streams
        .filter(|kind| *kind == ffmpeg::media::Type::Video)
        .count()
        == 1
}

// Edit lists can hide negative pre-roll from AVAssetReader while FFmpeg still indexes it.
fn validated_sample_times(times: Vec<f64>) -> Vec<f64> {
    if times.iter().any(|&time| !time.is_finite() || time < 0.0)
        || !times.windows(2).all(|pair| pair[0] < pair[1])
    {
        return Vec::new();
    }
    times
}

enum SelectedContainerIndex {
    Ffmpeg(ContainerIndex),
    Parsed(Vec<(u32, f64)>),
}

fn ffmpeg_container_index(
    stream: &avformat::stream::Stream,
    fps: f64,
    duration_secs: f64,
) -> Option<ContainerIndex> {
    let time_base = stream.time_base();
    let raw = unsafe { stream.as_ptr() };
    if unsafe { (*(*raw).codecpar).video_delay } > 0 {
        return None;
    }
    let count = unsafe { ffmpeg::ffi::avformat_index_get_entries_count(raw) };
    if count <= 0 {
        return None;
    }

    let mut keyframes = Vec::new();
    let mut sample_times = Vec::new();
    for index in 0..count {
        let entry =
            unsafe { ffmpeg::ffi::avformat_index_get_entry(raw.cast_mut(), index).as_ref() }?;
        let secs = ticks_to_secs(entry.timestamp, time_base);
        sample_times.push(secs);
        let flags = entry.flags();
        if flags & ffmpeg::ffi::AVINDEX_KEYFRAME != 0 {
            keyframes.push(((secs * fps).round() as u32, secs));
        }
    }

    let last_secs = *sample_times.last()?;
    let sample_times = if stream.frames() == i64::from(count) {
        validated_sample_times(sample_times)
    } else {
        Vec::new()
    };
    let covers_stream =
        duration_secs > 0.0 && last_secs >= duration_secs - INDEX_COVERAGE_SLACK_SECS;
    (covers_stream && !keyframes.is_empty()).then_some(ContainerIndex {
        keyframes,
        sample_times,
    })
}

struct KeyframeScan {
    keyframes: Vec<(u32, f64)>,
    max_pts: i64,
    samples: usize,
    time_base: ffmpeg::Rational,
    fps: f64,
}

impl KeyframeScan {
    fn new(time_base: ffmpeg::Rational, fps: f64) -> Self {
        Self {
            keyframes: Vec::new(),
            max_pts: i64::MIN,
            samples: 0,
            time_base,
            fps,
        }
    }

    fn push(&mut self, pts: i64, sync: bool) -> Option<()> {
        if self.samples >= MAX_INDEX_SAMPLES {
            return None;
        }
        self.samples += 1;
        self.max_pts = self.max_pts.max(pts);
        if sync {
            let secs = ticks_to_secs(pts, self.time_base);
            self.keyframes
                .push(((secs * self.fps).round() as u32, secs));
        }
        Some(())
    }

    fn finish(self, duration_secs: f64) -> Option<Vec<(u32, f64)>> {
        if self.samples == 0 {
            return None;
        }
        let last_secs = ticks_to_secs(self.max_pts, self.time_base);
        let covers_stream =
            duration_secs > 0.0 && last_secs >= duration_secs - INDEX_COVERAGE_SLACK_SECS;
        (covers_stream && !self.keyframes.is_empty()).then_some(self.keyframes)
    }
}

#[derive(Clone, Copy)]
struct FragmentDefaults {
    duration: u32,
    flags: u32,
}

fn parsed_container_keyframes(
    path: &Path,
    track_id: i32,
    time_base: ffmpeg::Rational,
    fps: f64,
    duration_secs: f64,
) -> Option<Vec<(u32, f64)>> {
    if time_base.numerator() != 1 {
        return None;
    }
    let timescale = u32::try_from(time_base.denominator()).ok()?;
    if timescale == 0 {
        return None;
    }
    let (moov_box, moov_end) = read_moov_with_end(path)?;
    let (_, header, size) = box_header(&moov_box)?;
    let moov = &moov_box[header..size];
    let track = find_track(moov, track_id)?;
    if track_timescale(track)? != timescale {
        return None;
    }
    let edit_offset = track_edit_offset(track)?;
    let mut scan = KeyframeScan::new(time_base, fps);
    if let Some(mvex) = child_box(moov, b"mvex") {
        if edit_offset != 0 || track_has_moov_samples(track)? {
            return None;
        }
        let defaults = fragment_defaults(mvex, track_id)?;
        scan_fragments(path, moov_end, track_id as u32, defaults, &mut scan)?;
        return scan.finish(duration_secs);
    }
    parse_stbl(track_stbl(track)?, edit_offset, &mut scan)?;
    scan.finish(duration_secs)
}

fn track_has_moov_samples(track: &[u8]) -> Option<bool> {
    let stbl = track_stbl(track)?;
    if let Some(stts) = child_box(stbl, b"stts") {
        let entries = read_be_u32(stts, 4)? as usize;
        for entry in 0..entries {
            if read_be_u32(stts, 8 + entry * 8)? > 0 {
                return Some(true);
            }
        }
    }
    if let Some(stsz) = child_box(stbl, b"stsz")
        && read_be_u32(stsz, 8)? > 0
    {
        return Some(true);
    }
    for kind in [b"stco", b"co64", b"stsc", b"stss", b"ctts"] {
        if let Some(table) = child_box(stbl, kind)
            && read_be_u32(table, 4)? > 0
        {
            return Some(true);
        }
    }
    Some(false)
}

fn find_track(moov: &[u8], track_id: i32) -> Option<&[u8]> {
    let track_id = track_id as u32;
    child_boxes(moov)
        .filter(|(kind, _)| kind == b"trak")
        .map(|(_, trak)| trak)
        .find(|trak| {
            child_box(trak, b"tkhd").and_then(|tkhd| {
                let id_at = if tkhd.first() == Some(&1) { 20 } else { 12 };
                read_be_u32(tkhd, id_at)
            }) == Some(track_id)
        })
}

fn track_timescale(track: &[u8]) -> Option<u32> {
    let mdia = child_box(track, b"mdia")?;
    let mdhd = child_box(mdia, b"mdhd")?;
    match *mdhd.first()? {
        0 => read_be_u32(mdhd, 12),
        1 => read_be_u32(mdhd, 20),
        _ => None,
    }
}

fn track_edit_offset(track: &[u8]) -> Option<i64> {
    let Some(edts) = child_box(track, b"edts") else {
        return Some(0);
    };
    let Some(elst) = child_box(edts, b"elst") else {
        return Some(0);
    };
    if read_be_u32(elst, 4)? != 1 {
        return None;
    }
    let media_time = match *elst.first()? {
        0 => i64::from(read_be_i32(elst, 12)?),
        1 => read_be_i64(elst, 16)?,
        _ => return None,
    };
    (media_time >= 0).then_some(media_time)
}

fn track_stbl(track: &[u8]) -> Option<&[u8]> {
    child_box(child_box(child_box(track, b"mdia")?, b"minf")?, b"stbl")
}

fn fragment_defaults(mvex: &[u8], track_id: i32) -> Option<FragmentDefaults> {
    let track_id = track_id as u32;
    child_boxes(mvex)
        .filter(|(kind, _)| kind == b"trex")
        .find_map(|(_, trex)| {
            if read_be_u32(trex, 4)? != track_id {
                return None;
            }
            Some(FragmentDefaults {
                duration: read_be_u32(trex, 12)?,
                flags: read_be_u32(trex, 20)?,
            })
        })
}

fn parse_stbl(stbl: &[u8], edit_offset: i64, scan: &mut KeyframeScan) -> Option<()> {
    let stts = child_box(stbl, b"stts")?;
    if *stts.first()? != 0 {
        return None;
    }
    let stts_entries = read_be_u32(stts, 4)? as usize;
    if 8usize.checked_add(stts_entries.checked_mul(8)?)? > stts.len() {
        return None;
    }
    let ctts = child_box(stbl, b"ctts");
    let (ctts_entries, ctts_version) = match ctts {
        Some(ctts) => {
            let version = *ctts.first()?;
            if version > 1 {
                return None;
            }
            let entries = read_be_u32(ctts, 4)? as usize;
            if 8usize.checked_add(entries.checked_mul(8)?)? > ctts.len() {
                return None;
            }
            (entries, version)
        }
        None => (0, 0),
    };
    let stss = child_box(stbl, b"stss");
    let stss_entries = match stss {
        Some(stss) => {
            if *stss.first()? != 0 {
                return None;
            }
            let entries = read_be_u32(stss, 4)? as usize;
            if 8usize.checked_add(entries.checked_mul(4)?)? > stss.len() {
                return None;
            }
            Some((stss, entries))
        }
        None => None,
    };
    let mut stss_index = 0usize;
    let mut next_sync = match stss_entries {
        Some((stss, entries)) if entries > 0 => Some(read_be_u32(stss, 8)?),
        _ => None,
    };
    let mut ctts_entry = 0usize;
    let mut ctts_remaining = 0u32;
    let mut ctts_offset = 0i64;
    let mut dts = 0i64;
    let mut sample = 0u32;
    for entry in 0..stts_entries {
        let count = read_be_u32(stts, 8 + entry * 8)?;
        let delta = i64::from(read_be_u32(stts, 12 + entry * 8)?);
        if scan
            .samples
            .checked_add(count as usize)
            .is_none_or(|total| total > MAX_INDEX_SAMPLES)
        {
            return None;
        }
        for _ in 0..count {
            if let Some(ctts) = ctts {
                if ctts_remaining == 0 {
                    if ctts_entry >= ctts_entries {
                        return None;
                    }
                    ctts_remaining = read_be_u32(ctts, 8 + ctts_entry * 8)?;
                    if ctts_remaining == 0 {
                        return None;
                    }
                    ctts_offset = match ctts_version {
                        0 => i64::from(read_be_u32(ctts, 12 + ctts_entry * 8)?),
                        _ => i64::from(read_be_i32(ctts, 12 + ctts_entry * 8)?),
                    };
                    ctts_entry += 1;
                }
                ctts_remaining -= 1;
            }
            sample = sample.checked_add(1)?;
            let sync = match stss_entries {
                Some((stss, entries)) => {
                    while let Some(next) = next_sync
                        && next < sample
                    {
                        stss_index += 1;
                        next_sync = if stss_index < entries {
                            Some(read_be_u32(stss, 8 + stss_index * 4)?)
                        } else {
                            None
                        };
                    }
                    if next_sync == Some(sample) {
                        stss_index += 1;
                        next_sync = if stss_index < entries {
                            Some(read_be_u32(stss, 8 + stss_index * 4)?)
                        } else {
                            None
                        };
                        true
                    } else {
                        false
                    }
                }
                None => true,
            };
            let pts = dts.checked_add(ctts_offset)?.checked_sub(edit_offset)?;
            scan.push(pts, sync)?;
            dts = dts.checked_add(delta)?;
        }
    }
    Some(())
}

fn scan_fragments(
    path: &Path,
    mut offset: u64,
    track_id: u32,
    defaults: FragmentDefaults,
    scan: &mut KeyframeScan,
) -> Option<()> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    while offset < file_len {
        let (kind, header, size) = top_box_header(&mut file, offset, file_len)?;
        if kind == *b"moof" {
            if size > MAX_MOOV_BYTES {
                return None;
            }
            let mut data = vec![0u8; size as usize];
            file.seek(SeekFrom::Start(offset)).ok()?;
            file.read_exact(&mut data).ok()?;
            parse_moof(&data[header as usize..], track_id, defaults, scan)?;
        }
        offset = offset.checked_add(size)?;
    }
    Some(())
}

fn parse_moof(
    moof: &[u8],
    track_id: u32,
    defaults: FragmentDefaults,
    scan: &mut KeyframeScan,
) -> Option<()> {
    for (kind, traf) in child_boxes(moof) {
        if kind != *b"traf" {
            continue;
        }
        let tfhd = child_box(traf, b"tfhd")?;
        let flags = read_be_u32(tfhd, 0)? & 0x00ff_ffff;
        if read_be_u32(tfhd, 4)? != track_id {
            continue;
        }
        let mut pos = 8usize;
        if flags & 0x1 != 0 {
            skip_bytes(tfhd, &mut pos, 8)?;
        }
        if flags & 0x2 != 0 {
            skip_bytes(tfhd, &mut pos, 4)?;
        }
        let mut duration = defaults.duration;
        let mut sample_flags = defaults.flags;
        if flags & 0x8 != 0 {
            duration = take_u32(tfhd, &mut pos)?;
        }
        if flags & 0x10 != 0 {
            skip_bytes(tfhd, &mut pos, 4)?;
        }
        if flags & 0x20 != 0 {
            sample_flags = take_u32(tfhd, &mut pos)?;
        }
        let tfdt = child_box(traf, b"tfdt")?;
        let mut dts = match *tfdt.first()? {
            0 => i64::from(read_be_u32(tfdt, 4)?),
            1 => read_be_i64(tfdt, 4)?,
            _ => return None,
        };
        for (kind, trun) in child_boxes(traf) {
            if kind != *b"trun" {
                continue;
            }
            let version = *trun.first()?;
            if version > 1 {
                return None;
            }
            let flags = read_be_u32(trun, 0)? & 0x00ff_ffff;
            let count = read_be_u32(trun, 4)? as usize;
            if scan
                .samples
                .checked_add(count)
                .is_none_or(|total| total > MAX_INDEX_SAMPLES)
            {
                return None;
            }
            let mut pos = 8usize;
            if flags & 0x1 != 0 {
                skip_bytes(trun, &mut pos, 4)?;
            }
            let first_flags = if flags & 0x4 != 0 {
                Some(take_u32(trun, &mut pos)?)
            } else {
                None
            };
            for index in 0..count {
                let mut sample_duration = duration;
                let mut flags_value = sample_flags;
                let mut cts_offset = 0i64;
                if flags & 0x100 != 0 {
                    sample_duration = take_u32(trun, &mut pos)?;
                }
                if flags & 0x200 != 0 {
                    skip_bytes(trun, &mut pos, 4)?;
                }
                if flags & 0x400 != 0 {
                    flags_value = take_u32(trun, &mut pos)?;
                }
                if flags & 0x800 != 0 {
                    let raw = take_u32(trun, &mut pos)?;
                    cts_offset = if version == 0 {
                        i64::from(raw)
                    } else {
                        i64::from(raw as i32)
                    };
                }
                if index == 0
                    && let Some(first) = first_flags
                {
                    flags_value = first;
                }
                let pts = dts.checked_add(cts_offset)?;
                scan.push(pts, flags_value & 0x0001_0000 == 0)?;
                dts = dts.checked_add(i64::from(sample_duration))?;
            }
        }
    }
    Some(())
}

fn take_u32(data: &[u8], pos: &mut usize) -> Option<u32> {
    let value = read_be_u32(data, *pos)?;
    *pos = pos.checked_add(4)?;
    Some(value)
}

fn skip_bytes(data: &[u8], pos: &mut usize, len: usize) -> Option<()> {
    *pos = pos.checked_add(len)?;
    (*pos <= data.len()).then_some(())
}

fn top_box_header(
    file: &mut std::fs::File,
    offset: u64,
    file_len: u64,
) -> Option<([u8; 4], u64, u64)> {
    use std::io::{Read, Seek, SeekFrom};

    if offset.checked_add(8)? > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut header = [0u8; 16];
    let available = (file_len - offset).min(16) as usize;
    file.read_exact(&mut header[..available]).ok()?;
    let kind: [u8; 4] = header[4..8].try_into().ok()?;
    let (size, header_len) = match u32::from_be_bytes(header[0..4].try_into().ok()?) {
        0 => (file_len - offset, 8),
        1 if available == 16 => (u64::from_be_bytes(header[8..16].try_into().ok()?), 16),
        1 => return None,
        size => (u64::from(size), 8),
    };
    if size < header_len || offset.checked_add(size)? > file_len {
        return None;
    }
    Some((kind, header_len, size))
}

fn box_header(data: &[u8]) -> Option<([u8; 4], usize, usize)> {
    let size = u32::from_be_bytes(data.get(0..4)?.try_into().ok()?) as u64;
    let kind: [u8; 4] = data.get(4..8)?.try_into().ok()?;
    let (size, header) = match size {
        0 => (data.len() as u64, 8),
        1 => (u64::from_be_bytes(data.get(8..16)?.try_into().ok()?), 16),
        size => (size, 8),
    };
    let size = usize::try_from(size).ok()?;
    (size >= header && size <= data.len()).then_some((kind, header, size))
}

fn child_boxes(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let (kind, header, size) = box_header(data)?;
        let payload = &data[header..size];
        data = &data[size..];
        Some((kind, payload))
    })
}

fn child_box<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    child_boxes(data)
        .find(|(child, _)| child == kind)
        .map(|(_, payload)| payload)
}

fn read_be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn read_be_i32(data: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn read_be_i64(data: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

fn read_moov_with_end(path: &Path) -> Option<(Vec<u8>, u64)> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut offset = 0u64;
    while offset < file_len {
        let (kind, _, size) = top_box_header(&mut file, offset, file_len)?;
        match &kind {
            b"moof" => return None,
            b"moov" if size <= MAX_MOOV_BYTES => {
                let mut data = vec![0u8; size as usize];
                file.seek(SeekFrom::Start(offset)).ok()?;
                file.read_exact(&mut data).ok()?;
                return Some((data, offset.checked_add(size)?));
            }
            b"moov" => return None,
            _ => {}
        }
        offset = offset.checked_add(size)?;
    }
    None
}

fn read_moov(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut offset = 0u64;
    let mut moov = None;
    while offset + 8 <= file_len {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; 16];
        let available = (file_len - offset).min(16) as usize;
        file.read_exact(&mut header[..available]).ok()?;
        let kind: [u8; 4] = header[4..8].try_into().ok()?;
        let (size, header_len) = match u32::from_be_bytes(header[0..4].try_into().ok()?) {
            0 => (file_len - offset, 8),
            1 if available == 16 => (u64::from_be_bytes(header[8..16].try_into().ok()?), 16),
            1 => return None,
            size => (u64::from(size), 8),
        };
        if size < header_len || offset + size > file_len {
            return None;
        }
        match &kind {
            b"moof" => return None,
            b"moov" if moov.is_none() && size <= MAX_MOOV_BYTES => {
                let mut data = vec![0u8; size as usize];
                file.seek(SeekFrom::Start(offset)).ok()?;
                file.read_exact(&mut data).ok()?;
                moov = Some(data);
            }
            b"moov" => return None,
            _ => {}
        }
        offset += size;
    }
    moov
}

// The sample table stores decode times, so it only matches presentation times
// when every composition offset in the track is zero: the track has no `ctts`
// box, or all of its entries are zero. Fragmented files keep offsets per
// fragment instead and are never eligible.
fn track_has_no_composition_offsets(path: &Path, track_id: i32) -> bool {
    let check = || -> Option<bool> {
        let moov_box = read_moov(path)?;
        let (_, header, size) = box_header(&moov_box)?;
        let moov = &moov_box[header..size];
        if child_box(moov, b"mvex").is_some() {
            return None;
        }
        let track = child_boxes(moov)
            .filter(|(kind, _)| kind == b"trak")
            .map(|(_, trak)| trak)
            .find(|trak| {
                child_box(trak, b"tkhd").and_then(|tkhd| {
                    let id_at = if tkhd.first() == Some(&1) { 20 } else { 12 };
                    read_be_u32(tkhd, id_at)
                }) == Some(track_id as u32)
            })?;
        let stbl = child_box(child_box(child_box(track, b"mdia")?, b"minf")?, b"stbl")?;
        let Some(ctts) = child_box(stbl, b"ctts") else {
            return Some(true);
        };
        let entries = read_be_u32(ctts, 4)? as usize;
        (0..entries)
            .map(|entry| read_be_u32(ctts, 8 + entry * 8 + 4))
            .try_fold(true, |all_zero, offset| Some(all_zero && offset? == 0))
    };
    check().unwrap_or(false)
}

fn is_mp4_family(input: &avformat::context::Input) -> bool {
    input
        .format()
        .name()
        .split(',')
        .any(|name| name == "mov" || name == "mp4")
}

fn container_keyframes(
    path: &Path,
    input: &avformat::context::Input,
    stream: &avformat::stream::Stream,
    fps: f64,
    duration_secs: f64,
) -> Option<SelectedContainerIndex> {
    if !is_mp4_family(input)
        || !single_video_track(input.streams().map(|stream| stream.parameters().medium()))
    {
        return None;
    }
    if track_has_no_composition_offsets(path, stream.id()) {
        ffmpeg_container_index(stream, fps, duration_secs).map(SelectedContainerIndex::Ffmpeg)
    } else {
        parsed_container_keyframes(path, stream.id(), stream.time_base(), fps, duration_secs)
            .map(SelectedContainerIndex::Parsed)
    }
}

fn scan_keyframes(
    input: &mut avformat::context::Input,
    stream_index: usize,
    time_base: ffmpeg::Rational,
    fps: f64,
) -> Vec<(u32, f64)> {
    let mut keyframes = Vec::new();
    for (stream, packet) in input.packets() {
        if stream.index() != stream_index || !packet.is_key() {
            continue;
        }
        let time_secs = ticks_to_secs(packet.pts().unwrap_or(0), time_base);
        keyframes.push(((time_secs * fps).round() as u32, time_secs));
    }
    keyframes
}

fn open_headers(path: &Path) -> Result<avformat::context::Input, String> {
    let cpath = path
        .to_str()
        .and_then(|value| std::ffi::CString::new(value).ok())
        .ok_or_else(|| format!("Invalid video path: {}", path.display()))?;
    let mut context = std::ptr::null_mut();
    let result = unsafe {
        ffmpeg::ffi::avformat_open_input(
            &mut context,
            cpath.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if result < 0 {
        return Err(format!(
            "Failed to open video for keyframe scan: {}",
            ffmpeg::Error::from(result)
        ));
    }
    Ok(unsafe { avformat::context::Input::wrap(context) })
}

fn try_build_from_headers(path: &Path, input: &avformat::context::Input) -> Option<KeyframeIndex> {
    if !is_mp4_family(input)
        || !single_video_track(input.streams().map(|stream| stream.parameters().medium()))
    {
        return None;
    }
    let video_stream = input
        .streams()
        .find(|stream| stream.parameters().medium() == ffmpeg::media::Type::Video)?;
    let time_base = video_stream.time_base();
    let rate = video_stream.avg_frame_rate();
    let duration = video_stream.duration();
    if time_base.numerator() <= 0
        || time_base.denominator() <= 0
        || rate.numerator() <= 0
        || rate.denominator() <= 0
        || duration <= 0
    {
        return None;
    }
    let parameters = video_stream.parameters();
    let raw = unsafe { &*parameters.as_ptr() };
    if raw.width <= 0
        || raw.height <= 0
        || raw.codec_id != ffmpeg::ffi::AVCodecID::AV_CODEC_ID_H264
        || raw.codec_tag != u32::from_le_bytes(*b"avc1")
        || raw.color_range == ffmpeg::ffi::AVColorRange::AVCOL_RANGE_JPEG
        || raw.extradata.is_null()
        || raw.extradata_size <= 0
        || (raw.format != ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_NONE as i32
            && raw.format != ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32
            && raw.format != ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_NV12 as i32)
    {
        return None;
    }
    let extradata =
        unsafe { std::slice::from_raw_parts(raw.extradata, raw.extradata_size as usize) };
    let sps = crate::ffmpeg::avc_record_header_info(extradata)?;
    if sps.full_range == Some(true)
        || sps.width != raw.width as u32
        || sps.height != raw.height as u32
    {
        return None;
    }
    let fps = f64::from(rate.numerator()) / f64::from(rate.denominator());
    let duration_secs = ticks_to_secs(duration, time_base);
    let (keyframes, sample_times) =
        match container_keyframes(path, input, &video_stream, fps, duration_secs)? {
            SelectedContainerIndex::Ffmpeg(index) => {
                // Without probing, video_delay reflects only ctts. A track with absent or
                // all-zero ctts and no bitstream_restriction_flag has PTS == DTS, so
                // keyframes match the fallback even if h264dec would raise has_b_frames on
                // POC jumps > 2 or non-reordered B-slices; sample_times stays populated
                // after validated_sample_times confirms strict monotonicity.
                if sps.max_num_reorder_frames.is_some_and(|frames| frames > 0) {
                    return None;
                }
                (index.keyframes, index.sample_times)
            }
            SelectedContainerIndex::Parsed(keyframes) => (keyframes, Vec::new()),
        };
    Some(KeyframeIndex {
        keyframes,
        sample_times,
        time_base,
        fps,
        duration_secs,
        pixel_format: Some(cv::PixelFormat::_420V),
        width: sps.width,
        height: sps.height,
    })
}

impl KeyframeIndex {
    pub fn build(path: &Path) -> Result<Self, String> {
        #[cfg(feature = "scripted")]
        if let Some(state) = crate::scripted::lookup(path) {
            return Ok(Self::from_script(&state.script));
        }

        let build_start = std::time::Instant::now();

        let mut input = open_headers(path)?;
        if let Some(index) = try_build_from_headers(path, &input) {
            let elapsed = build_start.elapsed();
            tracing::info!(
                path = %path.display(),
                keyframe_count = index.keyframes.len(),
                fps = index.fps,
                duration_secs = index.duration_secs,
                from_container = true,
                from_headers = true,
                build_ms = elapsed.as_millis(),
                "Built keyframe index"
            );
            return Ok(index);
        }

        let probed = unsafe {
            ffmpeg::ffi::avformat_find_stream_info(input.as_mut_ptr(), std::ptr::null_mut())
        };
        if probed < 0 {
            return Err(format!(
                "Failed to open video for keyframe scan: {}",
                ffmpeg::Error::from(probed)
            ));
        }

        let (stream_index, time_base, fps, duration_secs, pixel_format, width, height, indexed) = {
            let video_stream = input
                .streams()
                .best(ffmpeg::media::Type::Video)
                .ok_or("No video stream found")?;

            let stream_index = video_stream.index();
            let time_base = video_stream.time_base();
            let fps = {
                let rate = video_stream.avg_frame_rate();
                if rate.denominator() == 0 {
                    30.0
                } else {
                    rate.numerator() as f64 / rate.denominator() as f64
                }
            };

            let duration_secs = {
                let duration = video_stream.duration();
                if duration > 0 {
                    duration as f64 * time_base.numerator() as f64 / time_base.denominator() as f64
                } else {
                    0.0
                }
            };

            let decoder = avcodec::Context::from_parameters(video_stream.parameters())
                .map_err(|e| format!("decoder context / {e}"))?
                .decoder()
                .video()
                .map_err(|e| format!("video decoder / {e}"))?;

            let pixel_format = pixel_to_pixel_format(decoder.format()).ok();
            let width = decoder.width();
            let height = decoder.height();
            let indexed =
                container_keyframes(path, &input, &video_stream, fps, duration_secs).map(|index| {
                    match index {
                        SelectedContainerIndex::Ffmpeg(index) => {
                            (index.keyframes, index.sample_times)
                        }
                        SelectedContainerIndex::Parsed(keyframes) => (keyframes, Vec::new()),
                    }
                });

            (
                stream_index,
                time_base,
                fps,
                duration_secs,
                pixel_format,
                width,
                height,
                indexed,
            )
        };

        let from_container = indexed.is_some();
        let (keyframes, sample_times) = match indexed {
            Some((keyframes, sample_times)) => (keyframes, sample_times),
            None => (
                scan_keyframes(&mut input, stream_index, time_base, fps),
                Vec::new(),
            ),
        };

        let elapsed = build_start.elapsed();
        tracing::info!(
            path = %path.display(),
            keyframe_count = keyframes.len(),
            fps = fps,
            duration_secs = duration_secs,
            from_container,
            build_ms = elapsed.as_millis(),
            "Built keyframe index"
        );

        Ok(Self {
            keyframes,
            sample_times,
            time_base,
            fps,
            duration_secs,
            pixel_format,
            width,
            height,
        })
    }

    #[cfg(feature = "scripted")]
    fn from_script(script: &crate::scripted::Script) -> Self {
        let fps = script.avg_fps();
        let keyframes = script
            .frames
            .iter()
            .filter(|frame| frame.keyframe)
            .map(|frame| {
                let secs = script.secs(frame.pts);
                ((secs * fps).round() as u32, secs)
            })
            .collect();
        Self {
            keyframes,
            sample_times: validated_sample_times(
                script
                    .frames
                    .iter()
                    .map(|frame| script.secs(frame.pts))
                    .collect(),
            ),
            time_base: ffmpeg::Rational::new(script.time_base.0, script.time_base.1),
            fps,
            duration_secs: script.duration_secs(),
            pixel_format: Some(cv::PixelFormat::_420V),
            width: crate::scripted::FRAME_WIDTH,
            height: crate::scripted::FRAME_HEIGHT,
        }
    }

    /// Complete presentation order for unfragmented MP4 tracks without reordering.
    pub fn sample_times(&self) -> &[f64] {
        &self.sample_times
    }

    pub fn nearest_keyframe_before(&self, target_frame: u32) -> Option<(u32, f64)> {
        if self.keyframes.is_empty() {
            return None;
        }

        let pos = self
            .keyframes
            .binary_search_by_key(&target_frame, |(frame, _)| *frame);

        match pos {
            Ok(i) => Some(self.keyframes[i]),
            Err(0) => None,
            Err(i) => Some(self.keyframes[i - 1]),
        }
    }

    pub fn nearest_keyframe_after(&self, target_frame: u32) -> Option<(u32, f64)> {
        if self.keyframes.is_empty() {
            return None;
        }

        let pos = self
            .keyframes
            .binary_search_by_key(&target_frame, |(frame, _)| *frame);

        let idx = match pos {
            Ok(i) => {
                if i + 1 < self.keyframes.len() {
                    i + 1
                } else {
                    i
                }
            }
            Err(i) => {
                if i < self.keyframes.len() {
                    i
                } else {
                    return None;
                }
            }
        };

        Some(self.keyframes[idx])
    }

    pub fn get_strategic_positions(&self, num_positions: usize) -> Vec<f64> {
        if self.keyframes.is_empty() || num_positions == 0 {
            return vec![0.0];
        }

        let total_keyframes = self.keyframes.len();
        if total_keyframes <= num_positions {
            return self.keyframes.iter().map(|(_, time)| *time).collect();
        }

        let mut positions: Vec<f64> = Vec::with_capacity(num_positions);

        positions.push(self.keyframes[0].1);

        if num_positions > 2 {
            let inner_count = num_positions - 2;
            let step = (total_keyframes - 1) as f64 / (inner_count + 1) as f64;
            for i in 1..=inner_count {
                let idx = (step * i as f64).round() as usize;
                let idx = idx.min(total_keyframes - 2);
                positions.push(self.keyframes[idx].1);
            }
        }

        if num_positions > 1 {
            positions.push(self.keyframes[total_keyframes - 1].1);
        }

        positions
    }

    pub fn fps(&self) -> f64 {
        self.fps
    }

    pub fn duration_secs(&self) -> f64 {
        self.duration_secs
    }

    pub fn keyframe_count(&self) -> usize {
        self.keyframes.len()
    }

    pub fn keyframes(&self) -> &[(u32, f64)] {
        &self.keyframes
    }

    pub fn cached_video_info(&self) -> Option<(cv::PixelFormat, u32, u32)> {
        self.pixel_format.map(|pf| (pf, self.width, self.height))
    }

    // The reader decodes from the sync sample at or before its start time, so
    // a start rounded to just below a keyframe decodes the whole previous GOP
    // and vends its last frame retimed to the start. Starting on the exact
    // stream tick keeps the decode on the requested keyframe.
    fn exact_time(&self, secs: f64) -> cm::Time {
        let numerator = i64::from(self.time_base.numerator());
        let denominator = self.time_base.denominator();
        if numerator <= 0 || denominator <= 0 {
            return cm::Time::with_secs(secs, 100);
        }
        let ticks = (secs * f64::from(denominator) / numerator as f64).round() as i64;
        cm::Time::new(ticks * numerator, denominator)
    }
}

fn seek_keyframe_time(keyframe_index: &KeyframeIndex, requested_time: f32) -> Option<f64> {
    let keyframes = keyframe_index.keyframes();
    // Rounded frame numbers can alias keyframes across a VFR gap and seek
    // past the image that should still be held at the requested time.
    let after_request = keyframes.partition_point(|(_, time)| *time <= f64::from(requested_time));
    keyframes
        .get(after_request.saturating_sub(1))
        .map(|(_, time)| *time)
}

fn compute_seek_time(keyframe_index: Option<&Arc<KeyframeIndex>>, requested_time: f32) -> f32 {
    keyframe_index
        .and_then(|index| seek_keyframe_time(index, requested_time))
        .map_or(requested_time, |time| time as f32)
}

fn reader_start_time(keyframe_index: Option<&Arc<KeyframeIndex>>, requested_time: f32) -> cm::Time {
    keyframe_index
        .and_then(|index| {
            seek_keyframe_time(index, requested_time).map(|time| index.exact_time(time))
        })
        .unwrap_or_else(|| cm::Time::with_secs(requested_time as f64, 100))
}

pub struct AVAssetReaderDecoder {
    path: PathBuf,
    pixel_format: cv::PixelFormat,
    tokio_handle: TokioHandle,
    source: ReaderSource,
    width: u32,
    height: u32,
    keyframe_index: Option<Arc<KeyframeIndex>>,
    current_position_secs: f32,
}

impl AVAssetReaderDecoder {
    pub fn new(path: PathBuf, tokio_handle: TokioHandle) -> Result<Self, String> {
        Self::new_at_position(path, tokio_handle, 0.0)
    }

    pub fn new_at_position(
        path: PathBuf,
        tokio_handle: TokioHandle,
        start_time: f32,
    ) -> Result<Self, String> {
        let keyframe_index = match KeyframeIndex::build(&path) {
            Ok(index) => Some(Arc::new(index)),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "Failed to build keyframe index, seeking may be slower"
                );
                None
            }
        };

        Self::new_with_keyframe_index(path, tokio_handle, start_time, keyframe_index)
    }

    pub fn new_with_keyframe_index(
        path: PathBuf,
        tokio_handle: TokioHandle,
        start_time: f32,
        keyframe_index: Option<Arc<KeyframeIndex>>,
    ) -> Result<Self, String> {
        let (pixel_format, width, height) = if let Some(info) = keyframe_index
            .as_ref()
            .and_then(|ki| ki.cached_video_info())
        {
            info
        } else {
            let input = ffmpeg::format::input(&path)
                .map_err(|e| format!("Failed to open video input '{}': {e}", path.display()))?;

            let input_stream = input
                .streams()
                .best(ffmpeg::media::Type::Video)
                .ok_or_else(|| format!("No video stream in '{}'", path.display()))?;

            let decoder = avcodec::Context::from_parameters(input_stream.parameters())
                .map_err(|e| format!("decoder context / {e}"))?
                .decoder()
                .video()
                .map_err(|e| format!("video decoder / {e}"))?;

            (
                pixel_to_pixel_format(decoder.format())?,
                decoder.width(),
                decoder.height(),
            )
        };

        let seek_time = compute_seek_time(keyframe_index.as_ref(), start_time);

        let source = Self::get_reader_track_output(
            &path,
            reader_start_time(keyframe_index.as_ref(), start_time),
            &tokio_handle,
            pixel_format,
            width,
            height,
        )?;

        Ok(Self {
            path,
            pixel_format,
            tokio_handle,
            source,
            width,
            height,
            keyframe_index,
            current_position_secs: seek_time,
        })
    }

    pub fn reset(&mut self, requested_time: f32) -> Result<(), String> {
        self.source.cancel_reading();

        let seek_time = compute_seek_time(self.keyframe_index.as_ref(), requested_time);

        self.source = Self::get_reader_track_output(
            &self.path,
            reader_start_time(self.keyframe_index.as_ref(), requested_time),
            &self.tokio_handle,
            self.pixel_format,
            self.width,
            self.height,
        )?;

        self.current_position_secs = seek_time;

        Ok(())
    }

    pub fn current_position_secs(&self) -> f32 {
        self.current_position_secs
    }

    pub fn update_position(&mut self, position_secs: f32) {
        self.current_position_secs = position_secs;
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    pub fn pixel_format(&self) -> cv::PixelFormat {
        self.pixel_format
    }

    pub fn take_keyframe_index(&mut self) -> Option<Arc<KeyframeIndex>> {
        self.keyframe_index.take()
    }

    pub fn keyframe_index(&self) -> Option<&Arc<KeyframeIndex>> {
        self.keyframe_index.as_ref()
    }

    pub fn keyframe_index_arc(&self) -> Option<Arc<KeyframeIndex>> {
        self.keyframe_index.clone()
    }

    fn get_reader_track_output(
        path: &Path,
        start: cm::Time,
        handle: &TokioHandle,
        pixel_format: cv::PixelFormat,
        width: u32,
        height: u32,
    ) -> Result<ReaderSource, String> {
        let time_range = cm::TimeRange {
            start,
            duration: cm::Time::infinity(),
        };

        #[cfg(feature = "scripted")]
        if let Some(state) = crate::scripted::lookup(path) {
            return Ok(ReaderSource::Scripted(crate::scripted::AvfReader::start(
                state,
                time_range.start,
            )));
        }

        let asset = av::UrlAsset::with_url(
            &ns::Url::with_fs_path_str(
                path.to_str()
                    .ok_or_else(|| format!("Invalid UTF-8 in path: {path:?}"))?,
                false,
            ),
            None,
        )
        .ok_or_else(|| format!("UrlAsset::with_url{{{path:?}}}"))?;

        let mut reader = av::AssetReader::with_asset(&asset)
            .map_err(|e| format!("AssetReader::with_asset: {e}"))?;

        reader.set_time_range(time_range);

        let tracks = handle
            .block_on(asset.load_tracks_with_media_type(av::MediaType::video()))
            .map_err(|e| format!("asset.load_tracks_with_media_type: {e}"))?;

        let track = tracks.get(0).map_err(|e| e.to_string())?;

        let mut reader_track_output = av::AssetReaderTrackOutput::with_track(
            &track,
            Some(&ns::Dictionary::with_keys_values(
                &[
                    cv::pixel_buffer::keys::pixel_format().as_ns(),
                    cv::pixel_buffer::keys::width().as_ns(),
                    cv::pixel_buffer::keys::height().as_ns(),
                ],
                &[
                    pixel_format.to_cf_number().as_ns().as_id_ref(),
                    ns::Number::with_u32(width).as_id_ref(),
                    ns::Number::with_u32(height).as_id_ref(),
                ],
            )),
        )
        .map_err(|e| format!("asset.reader_track_output{{{pixel_format:?}}}): {e}"))?;

        reader_track_output.set_always_copies_sample_data(false);

        reader
            .add_output(&reader_track_output)
            .map_err(|e| format!("reader.add_output: {e}"))?;

        reader
            .start_reading()
            .map_err(|e| format!("reader.start_reading: {e}"))?;

        Ok(ReaderSource::Native {
            track_output: reader_track_output,
            reader,
        })
    }

    pub fn frames(&mut self) -> FramesIter<'_> {
        FramesIter {
            source: &mut self.source,
        }
    }

    /// Only a completed reader can confirm the end of the indexed track.
    pub fn completed(&self) -> bool {
        match &self.source {
            ReaderSource::Native { reader, .. } => {
                reader.status() == av::AssetReaderStatus::Completed
            }
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(reader) => !reader.failed() && reader.at_end(),
        }
    }

    /// Why the reader stopped vending, when it failed instead of reaching the
    /// end of its range. A failed reader never vends again.
    pub fn failure(&self) -> Option<String> {
        match &self.source {
            ReaderSource::Native { reader, .. } => {
                (reader.status() == av::AssetReaderStatus::Failed).then(|| {
                    reader.error().map_or_else(
                        || "unknown error".to_string(),
                        |error| format!("{} ({})", error.localized_description(), error.code()),
                    )
                })
            }
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(reader) => reader
                .failed()
                .then(|| "scripted decode failure".to_string()),
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }
}

enum ReaderSource {
    Native {
        track_output: R<av::AssetReaderTrackOutput>,
        reader: R<av::AssetReader>,
    },
    #[cfg(feature = "scripted")]
    Scripted(crate::scripted::AvfReader),
}

impl ReaderSource {
    fn cancel_reading(&mut self) {
        match self {
            Self::Native { reader, .. } => reader.cancel_reading(),
            #[cfg(feature = "scripted")]
            Self::Scripted(_) => {}
        }
    }
}

pub struct FramesIter<'a> {
    source: &'a mut ReaderSource,
}

impl Drop for AVAssetReaderDecoder {
    fn drop(&mut self) {
        self.source.cancel_reading();
    }
}

impl<'a> Iterator for FramesIter<'a> {
    type Item = ns::ExResult<'static, arc::R<cm::SampleBuf>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.source {
            ReaderSource::Native { track_output, .. } => track_output.next_sample_buf().transpose(),
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(reader) => reader.next_sample_buf().map(Ok),
        }
    }
}

pub fn pixel_to_pixel_format(pixel: avformat::Pixel) -> Result<cv::PixelFormat, String> {
    match pixel {
        avformat::Pixel::NV12 => Ok(cv::PixelFormat::_420V),
        avformat::Pixel::YUV420P => Ok(cv::PixelFormat::_420V),
        avformat::Pixel::RGBA => Ok(cv::PixelFormat::_32_RGBA),
        avformat::Pixel::BGRA => Ok(cv::PixelFormat::_32_BGRA),
        other => {
            tracing::error!(
                pixel_format = ?other,
                "Unhandled pixel format encountered - no mapping to cv::PixelFormat available"
            );
            Err(format!(
                "Unsupported pixel format: {other:?}. Supported formats: NV12, YUV420P, RGBA, BGRA"
            ))
        }
    }
}

pub fn pixel_format_to_pixel(format: cv::PixelFormat) -> avformat::Pixel {
    match format {
        cv::PixelFormat::_420V => avformat::Pixel::NV12,
        cv::PixelFormat::_32_RGBA => avformat::Pixel::RGBA,
        cv::PixelFormat::_32_BGRA => avformat::Pixel::BGRA,
        _ => avformat::Pixel::RGBA,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_video_track_can_certify_samples() {
        use ffmpeg::media::Type::{Audio, Video};
        assert!(single_video_track([Audio, Video, Audio].into_iter()));
        assert!(!single_video_track([Video, Audio, Video].into_iter()));
        assert!(!single_video_track([Audio].into_iter()));
    }

    #[test]
    fn hidden_preroll_invalidates_the_entire_sample_index() {
        assert!(validated_sample_times(vec![-0.5, 0.0, 0.5]).is_empty());
        assert!(validated_sample_times(vec![0.0, -0.5, 0.5]).is_empty());
        assert_eq!(validated_sample_times(vec![-0.0, 0.5]), vec![0.0, 0.5]);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ContainerIndexSource {
        FfmpegIndex,
        ParsedMetadata,
    }

    type Keyframes = Vec<(u32, f64)>;

    fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = (payload.len() as u32 + 8).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn zero_count_ctts_falls_back_to_the_packet_scan() {
        let mut stts = vec![0u8; 4];
        stts.extend_from_slice(&1u32.to_be_bytes());
        stts.extend_from_slice(&1u32.to_be_bytes());
        stts.extend_from_slice(&512u32.to_be_bytes());
        let mut stbl = box_bytes(b"stts", &stts);
        let mut ctts = vec![0u8; 4];
        ctts.extend_from_slice(&1u32.to_be_bytes());
        ctts.extend_from_slice(&0u32.to_be_bytes());
        ctts.extend_from_slice(&0u32.to_be_bytes());
        stbl.extend(box_bytes(b"ctts", &ctts));
        let mut scan = KeyframeScan::new(ffmpeg::Rational::new(1, 600), 2.0);
        assert!(parse_stbl(&stbl, 0, &mut scan).is_none());
    }

    fn seek_index(keyframes: Keyframes) -> Arc<KeyframeIndex> {
        Arc::new(KeyframeIndex {
            sample_times: Vec::new(),
            keyframes,
            time_base: ffmpeg::Rational::new(1, 600),
            fps: 2.0,
            duration_secs: 8.0,
            pixel_format: None,
            width: 0,
            height: 0,
        })
    }

    #[test]
    fn seek_time_does_not_round_forward_across_a_vfr_gap() {
        let index = seek_index(vec![(0, 0.0), (6, 3.2), (10, 5.0)]);
        assert_eq!(compute_seek_time(Some(&index), 3.0), 0.0);
        assert_eq!(compute_seek_time(Some(&index), 3.2), 3.2);
        assert_eq!(compute_seek_time(Some(&index), 4.9), 3.2);
        assert_eq!(compute_seek_time(Some(&index), 5.0), 5.0);
    }

    #[test]
    fn seek_time_distinguishes_keyframes_with_the_same_rounded_number() {
        let index = seek_index(vec![(0, 0.0), (6, 2.8), (6, 3.2)]);
        assert_eq!(compute_seek_time(Some(&index), 3.0), 2.8);
    }

    #[test]
    fn seek_time_preserves_start_and_missing_index_fallbacks() {
        let index = seek_index(vec![(1, 0.3), (2, 1.0)]);
        assert_eq!(compute_seek_time(Some(&index), 0.0), 0.3);
        assert_eq!(compute_seek_time(Some(&index), 8.0), 1.0);
        assert_eq!(compute_seek_time(Some(&seek_index(Vec::new())), 3.0), 3.0);
        assert_eq!(compute_seek_time(None, 3.0), 3.0);
    }

    #[test]
    fn reader_starts_on_the_exact_keyframe_tick() {
        let index = seek_index(vec![(0, 0.0), (1, 577.0 / 600.0), (3, 1147.0 / 600.0)]);
        let start = reader_start_time(Some(&index), 1.5);
        assert_eq!((start.value, start.scale), (577, 600));
        let start = reader_start_time(Some(&index), 1.92);
        assert_eq!((start.value, start.scale), (1147, 600));
        let start = reader_start_time(None, 1.5);
        assert_eq!((start.value, start.scale), (150, 100));
    }

    fn both_indexes(path: &Path) -> Option<(Option<(ContainerIndexSource, Keyframes)>, Keyframes)> {
        ffmpeg::init().unwrap();
        let mut input = avformat::input(path).ok()?;
        let (stream_index, time_base, fps, indexed) = {
            let stream = input.streams().best(ffmpeg::media::Type::Video)?;
            let rate = stream.avg_frame_rate();
            let fps = f64::from(rate.numerator()) / f64::from(rate.denominator().max(1));
            let duration_secs = ticks_to_secs(stream.duration(), stream.time_base());
            let indexed =
                container_keyframes(path, &input, &stream, fps, duration_secs).map(|index| {
                    match index {
                        SelectedContainerIndex::Ffmpeg(index) => {
                            (ContainerIndexSource::FfmpegIndex, index.keyframes)
                        }
                        SelectedContainerIndex::Parsed(keyframes) => {
                            (ContainerIndexSource::ParsedMetadata, keyframes)
                        }
                    }
                });
            (stream.index(), stream.time_base(), fps, indexed)
        };
        let scanned = scan_keyframes(&mut input, stream_index, time_base, fps);
        Some((indexed, scanned))
    }

    #[test]
    fn streams_without_reordering_read_keyframes_from_the_ffmpeg_index() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-no-reordering.mp4");
        let (indexed, scanned) = both_indexes(&fixture).unwrap();
        let (source, indexed) =
            indexed.expect("a stream without reordering should use the FFmpeg index");
        assert_eq!(source, ContainerIndexSource::FfmpegIndex);
        assert_eq!(indexed, scanned);
        assert_eq!(
            indexed,
            vec![
                (0, 0.0),
                (15, 0.5),
                (30, 1.0),
                (45, 1.5),
                (60, 2.0),
                (75, 2.5)
            ]
        );
    }

    #[test]
    fn composition_offsets_later_in_the_track_match_the_packet_scan() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/h264-varying-composition-offset.mp4");
        let (indexed, scanned) = both_indexes(&fixture).unwrap();
        let (source, indexed) =
            indexed.expect("a track with composition offsets should use parsed metadata");
        assert_eq!(source, ContainerIndexSource::ParsedMetadata);
        assert_eq!(indexed, scanned);
        let times: Vec<f64> = indexed.iter().map(|(_, secs)| *secs).collect();
        let expected = [0.0, 0.5, 1.5, 2.0, 2.483_333, 2.733_333];
        assert_eq!(times.len(), expected.len());
        for (time, expected) in times.iter().zip(expected) {
            assert!((time - expected).abs() < 1e-3, "{times:?}");
        }
    }

    #[test]
    fn streams_with_reordering_match_the_packet_scan() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-decoder-lifecycle.mp4");
        let (indexed, scanned) = both_indexes(&fixture).unwrap();
        let (source, indexed) = indexed.expect("a reordered stream should use parsed metadata");
        assert_eq!(source, ContainerIndexSource::ParsedMetadata);
        assert_eq!(indexed, scanned);
    }

    #[test]
    fn fragmented_and_reordered_fixtures_match_the_packet_scan() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/media-server/src/__tests__/fixtures");
        for name in ["test-bframes-64.mp4", "test-bframes-64-fragmented.mp4"] {
            let path = fixtures.join(name);
            let (indexed, scanned) = both_indexes(&path).unwrap();
            let (source, indexed) =
                indexed.expect("fragmented or reordered tracks should use parsed metadata");
            assert_eq!(source, ContainerIndexSource::ParsedMetadata, "{name}");
            assert_eq!(indexed, scanned, "{name}");
        }
    }

    #[test]
    fn fragmented_fixtures_with_moov_samples_fall_back_to_the_packet_scan() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/h264-fragmented-with-moov-samples.mp4");
        let (indexed, scanned) = both_indexes(&fixture).unwrap();
        assert!(
            indexed.is_none(),
            "fragmented tracks with initial moov samples require the packet scan"
        );
        assert_eq!(scanned.first().map(|(_, secs)| *secs), Some(0.0));
        assert_eq!(KeyframeIndex::build(&fixture).unwrap().keyframes(), scanned);
    }

    #[test]
    #[ignore = "benchmark; measures KeyframeIndex::build for CAP_KEYFRAME_BENCH_FILES"]
    fn benchmark_keyframe_index_build() {
        use std::hash::{Hash, Hasher};
        use std::time::Instant;

        let Ok(files) = std::env::var("CAP_KEYFRAME_BENCH_FILES") else {
            return;
        };
        let repeats: usize = std::env::var("CAP_KEYFRAME_BENCH_REPEATS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(9);
        let digest = |keyframes: &[(u32, f64)]| {
            let mut digest = std::collections::hash_map::DefaultHasher::new();
            for (frame, secs) in keyframes {
                frame.hash(&mut digest);
                secs.to_bits().hash(&mut digest);
            }
            digest.finish()
        };
        ffmpeg::init().unwrap();
        for file in files.split(':').filter(|file| !file.is_empty()) {
            let path = Path::new(file);
            let warm = KeyframeIndex::build(path).unwrap();
            let expected = digest(warm.keyframes());
            let mut times = Vec::with_capacity(repeats);
            let mut keyframes = 0;
            for _ in 0..repeats {
                let start = Instant::now();
                let index = KeyframeIndex::build(path).unwrap();
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                keyframes = index.keyframe_count();
                assert_eq!(digest(index.keyframes()), expected);
            }
            times.sort_by(f64::total_cmp);
            println!(
                "{file}: keyframes={keyframes} median_ms={:.3} min_ms={:.3} digest={expected:016x}",
                times[times.len() / 2],
                times[0],
            );
        }
    }

    #[test]
    #[ignore = "compares real recordings listed in CAP_KEYFRAME_INDEX_FILES (colon separated)"]
    fn container_index_matches_real_recordings() {
        let Ok(files) = std::env::var("CAP_KEYFRAME_INDEX_FILES") else {
            return;
        };
        let mut mismatches = Vec::new();
        for file in files.split(':').filter(|file| !file.is_empty()) {
            let Some((indexed, scanned)) = both_indexes(Path::new(file)) else {
                println!("{file}: unreadable");
                continue;
            };
            let outcome = match &indexed {
                None => "scan",
                Some((_, indexed)) if *indexed == scanned => "identical",
                Some((_, indexed)) if indexed.iter().all(|keyframe| scanned.contains(keyframe)) => {
                    "subset"
                }
                Some(_) => {
                    mismatches.push(file.to_string());
                    "mismatch"
                }
            };
            println!(
                "{file}: outcome={outcome} source={:?} container={:?} scan={}",
                indexed.as_ref().map(|(source, _)| source),
                indexed.as_ref().map(|(_, keyframes)| keyframes.len()),
                scanned.len()
            );
        }
        assert!(
            mismatches.is_empty(),
            "index differs from scan: {mismatches:#?}"
        );
    }

    fn build_with_full_probe(path: &Path) -> KeyframeIndex {
        let mut input = avformat::input(path).unwrap();
        let (stream_index, time_base, fps, duration_secs, pixel_format, width, height, indexed) =
            {
                let video_stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
                let rate = video_stream.avg_frame_rate();
                let fps = if rate.denominator() == 0 {
                    30.0
                } else {
                    rate.numerator() as f64 / rate.denominator() as f64
                };
                let time_base = video_stream.time_base();
                let duration = video_stream.duration();
                let duration_secs = if duration > 0 {
                    ticks_to_secs(duration, time_base)
                } else {
                    0.0
                };
                let decoder = avcodec::Context::from_parameters(video_stream.parameters())
                    .unwrap()
                    .decoder()
                    .video()
                    .unwrap();
                let indexed = container_keyframes(path, &input, &video_stream, fps, duration_secs)
                    .map(|index| match index {
                        SelectedContainerIndex::Ffmpeg(index) => {
                            (index.keyframes, index.sample_times)
                        }
                        SelectedContainerIndex::Parsed(keyframes) => (keyframes, Vec::new()),
                    });
                (
                    video_stream.index(),
                    time_base,
                    fps,
                    duration_secs,
                    pixel_to_pixel_format(decoder.format()).ok(),
                    decoder.width(),
                    decoder.height(),
                    indexed,
                )
            };
        let (keyframes, sample_times) = indexed.unwrap_or_else(|| {
            (
                scan_keyframes(&mut input, stream_index, time_base, fps),
                Vec::new(),
            )
        });
        KeyframeIndex {
            keyframes,
            sample_times,
            time_base,
            fps,
            duration_secs,
            pixel_format,
            width,
            height,
        }
    }

    fn assert_indexes_equal(path: &Path, actual: &KeyframeIndex, expected: &KeyframeIndex) {
        assert_eq!(actual.keyframes, expected.keyframes, "{path:?}");
        assert_eq!(actual.sample_times, expected.sample_times, "{path:?}");
        assert_eq!(actual.time_base, expected.time_base, "{path:?}");
        assert_eq!(actual.fps.to_bits(), expected.fps.to_bits(), "{path:?}");
        assert_eq!(
            actual.duration_secs.to_bits(),
            expected.duration_secs.to_bits(),
            "{path:?}"
        );
        assert_eq!(actual.pixel_format, expected.pixel_format, "{path:?}");
        assert_eq!(actual.width, expected.width, "{path:?}");
        assert_eq!(actual.height, expected.height, "{path:?}");
    }

    #[test]
    fn header_fast_path_matches_full_probe_on_repo_fixtures() {
        ffmpeg::init().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fast_fixtures = [
            "tests/fixtures/h264-no-reordering.mp4",
            "tests/fixtures/h264-decoder-lifecycle.mp4",
            "tests/fixtures/h264-varying-composition-offset.mp4",
            "tests/fixtures/h264-one-tick-backward-pts.mp4",
            "../render-farm/tests/fixtures/small.mp4",
            "../render-farm/tests/fixtures/8k-uhd.mp4",
            "../../apps/web/public/windows-smartscreen.mp4",
            "../../apps/web/public/illustrations/homepage-animation.mp4",
            "../../apps/media-server/src/__tests__/fixtures/test-bframes-64.mp4",
            "../../apps/media-server/src/__tests__/fixtures/test-with-audio.mp4",
            "../../apps/media-server/src/__tests__/fixtures/test-no-audio.mp4",
            "../../apps/media-server/src/__tests__/fixtures/test-rotated.mp4",
            "../../apps/media-server/src/__tests__/fixtures/test-hdr-tagged.mp4",
        ];
        for rel in fast_fixtures {
            let path = root.join(rel);
            let input = open_headers(&path).unwrap();
            let fast = try_build_from_headers(&path, &input);
            assert!(fast.is_some(), "expected header fast path for {rel}");
            let expected = build_with_full_probe(&path);
            assert_indexes_equal(&path, &fast.unwrap(), &expected);
            assert_indexes_equal(&path, &KeyframeIndex::build(&path).unwrap(), &expected);
        }

        let fallback_fixtures = [
            "tests/fixtures/h264-fragmented-with-moov-samples.mp4",
            "../render-farm/tests/fixtures/understated.mp4",
            "../../apps/media-server/src/__tests__/fixtures/test-bframes-64-fragmented.mp4",
            "../../apps/media-server/src/__tests__/fixtures/test-bframes-64-pcm.mov",
            "../../apps/media-server/src/__tests__/fixtures/test-dolby-vision-p5.mp4",
        ];
        for rel in fallback_fixtures {
            let path = root.join(rel);
            let input = open_headers(&path).unwrap();
            assert!(
                try_build_from_headers(&path, &input).is_none(),
                "expected fallback for {rel}"
            );
            let expected = build_with_full_probe(&path);
            assert_indexes_equal(&path, &KeyframeIndex::build(&path).unwrap(), &expected);
        }
    }

    #[test]
    fn header_fast_path_rejects_full_range_and_non_420_and_avc3() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        for (name, pixel, full_range) in [
            ("fullrange.mp4", avformat::Pixel::YUVJ420P, true),
            ("yuv444.mp4", avformat::Pixel::YUV444P, false),
        ] {
            let path = dir.path().join(name);
            let codec = avcodec::encoder::find(avcodec::Id::H264).unwrap();
            let mut output = avformat::output(&path).unwrap();
            let mut encoder = avcodec::Context::new_with_codec(codec)
                .encoder()
                .video()
                .unwrap();
            encoder.set_width(64);
            encoder.set_height(64);
            encoder.set_format(pixel);
            encoder.set_time_base((1, 30));
            if full_range {
                encoder.set_color_range(ffmpeg::util::color::Range::JPEG);
            }
            let mut encoder = encoder.open_as(codec).unwrap();
            output.add_stream(codec).unwrap().set_parameters(&encoder);
            output.write_header().unwrap();
            let mut frame = ffmpeg::frame::Video::new(pixel, 64, 64);
            for plane in 0..frame.planes() {
                frame.data_mut(plane).fill(128);
            }
            frame.set_pts(Some(0));
            encoder.send_frame(&frame).unwrap();
            encoder.send_eof().unwrap();
            let mut packet = ffmpeg::Packet::empty();
            while encoder.receive_packet(&mut packet).is_ok() {
                packet.set_stream(0);
                packet.rescale_ts((1, 30), output.stream(0).unwrap().time_base());
                packet.write_interleaved(&mut output).unwrap();
            }
            output.write_trailer().unwrap();

            let input = open_headers(&path).unwrap();
            assert!(
                try_build_from_headers(&path, &input).is_none(),
                "expected fallback for {name}"
            );
            let expected = build_with_full_probe(&path);
            assert_indexes_equal(&path, &KeyframeIndex::build(&path).unwrap(), &expected);
        }

        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-no-reordering.mp4");
        let mut bytes = std::fs::read(&source).unwrap();
        let pos = bytes
            .windows(4)
            .rposition(|window| window == b"avc1")
            .unwrap();
        bytes[pos..pos + 4].copy_from_slice(b"avc3");
        let avc3_path = dir.path().join("avc3.mp4");
        std::fs::write(&avc3_path, bytes).unwrap();
        let input = open_headers(&avc3_path).unwrap();
        assert!(try_build_from_headers(&avc3_path, &input).is_none());

        let colr_path = dir.path().join("colr-full-range.mp4");
        let mut src = avformat::input(&source).unwrap();
        let src_stream = src.streams().best(ffmpeg::media::Type::Video).unwrap();
        let mut dst = avformat::output(&colr_path).unwrap();
        let mut dst_stream = dst.add_stream(ffmpeg::codec::Id::None).unwrap();
        dst_stream.set_parameters(src_stream.parameters());
        unsafe {
            let par = (*dst_stream.as_mut_ptr()).codecpar;
            (*par).codec_tag = 0;
            (*par).color_range = ffmpeg::ffi::AVColorRange::AVCOL_RANGE_JPEG;
        }
        let mut opts = ffmpeg::Dictionary::new();
        opts.set("movflags", "write_colr");
        dst.write_header_with(opts).unwrap();
        let src_tb = src_stream.time_base();
        let dst_tb = dst.stream(0).unwrap().time_base();
        for (_, mut packet) in src.packets() {
            packet.set_stream(0);
            packet.rescale_ts(src_tb, dst_tb);
            packet.write_interleaved(&mut dst).unwrap();
        }
        dst.write_trailer().unwrap();
        let input = open_headers(&colr_path).unwrap();
        assert!(try_build_from_headers(&colr_path, &input).is_none());
        let expected = build_with_full_probe(&colr_path);
        assert_indexes_equal(
            &colr_path,
            &KeyframeIndex::build(&colr_path).unwrap(),
            &expected,
        );
    }

    #[test]
    fn open_headers_rejects_invalid_utf8_and_nul_paths() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let bad_utf8 = Path::new(OsStr::from_bytes(b"/tmp/\xff.mp4"));
        assert!(KeyframeIndex::build(bad_utf8).is_err());
        let with_nul = Path::new(OsStr::from_bytes(b"/tmp/a\0b.mp4"));
        assert!(KeyframeIndex::build(with_nul).is_err());
    }
}
