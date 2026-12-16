use std::path::{Path, PathBuf};
use std::sync::Arc;

use cidre::{
    arc::{self, R},
    av, cm, cv, define_obj_type, ns, objc,
};
use ffmpeg::{codec as avcodec, format as avformat};
use tokio::runtime::Handle as TokioHandle;

#[derive(Clone)]
pub struct KeyframeIndex {
    keyframes: Vec<(u32, f64)>,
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

// MP4/MOV demuxers load every sample's flags from the sample table when the
// file is opened, so keyframes are known without reading any media. The table
// stores decode timestamps, which only match presentation timestamps when the
// stream has no reordering delay, and fragmented files only index the
// fragments read so far; either case falls back to scanning packets.
fn container_keyframes(
    stream: &avformat::stream::Stream,
    fps: f64,
    duration_secs: f64,
) -> Option<Vec<(u32, f64)>> {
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
    let mut last_secs = f64::MIN;
    for index in 0..count {
        let entry =
            unsafe { ffmpeg::ffi::avformat_index_get_entry(raw.cast_mut(), index).as_ref() }?;
        let secs = ticks_to_secs(entry.timestamp, time_base);
        last_secs = last_secs.max(secs);
        let flags = entry.flags();
        if flags & ffmpeg::ffi::AVINDEX_KEYFRAME != 0 {
            keyframes.push(((secs * fps).round() as u32, secs));
        }
    }

    let covers_stream =
        duration_secs > 0.0 && last_secs >= duration_secs - INDEX_COVERAGE_SLACK_SECS;
    (covers_stream && !keyframes.is_empty()).then_some(keyframes)
}

const INDEX_COVERAGE_SLACK_SECS: f64 = 1.0;

const MAX_MOOV_BYTES: u64 = 64 * 1024 * 1024;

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

impl KeyframeIndex {
    pub fn build(path: &Path) -> Result<Self, String> {
        #[cfg(feature = "scripted")]
        if let Some(state) = crate::scripted::lookup(path) {
            return Ok(Self::from_script(&state.script));
        }

        let build_start = std::time::Instant::now();

        let mut input = avformat::input(path)
            .map_err(|e| format!("Failed to open video for keyframe scan: {e}"))?;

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
            let indexed = container_keyframes(&video_stream, fps, duration_secs).filter(|_| {
                is_mp4_family(&input) && track_has_no_composition_offsets(path, video_stream.id())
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
        let keyframes = match indexed {
            Some(keyframes) => keyframes,
            None => scan_keyframes(&mut input, stream_index, time_base, fps),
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
            time_base: ffmpeg::Rational::new(script.time_base.0, script.time_base.1),
            fps,
            duration_secs: script.duration_secs(),
            pixel_format: Some(cv::PixelFormat::_420V),
            width: crate::scripted::FRAME_WIDTH,
            height: crate::scripted::FRAME_HEIGHT,
        }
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

const MAX_BOUNDED_DRAIN_PROBES: usize = 3;

define_obj_type!(RandomAccessTrackOutput(av::AssetReaderTrackOutput));

impl RandomAccessTrackOutput {
    #[objc::msg_send(setSupportsRandomAccess:)]
    fn set_supports_random_access(&mut self, value: bool);
}

fn set_supports_random_access(output: &mut av::AssetReaderTrackOutput, value: bool) {
    let output: &mut RandomAccessTrackOutput = unsafe { std::mem::transmute(output) };
    output.set_supports_random_access(value);
}

define_obj_type!(TimeRangeValue(ns::Value));

impl TimeRangeValue {
    fn cls_ptr() -> *const std::ffi::c_void {
        ns::Value::cls_ptr()
    }

    #[objc::msg_send(valueWithCMTimeRange:)]
    fn with_cm_time_range(range: cm::TimeRange) -> arc::R<ns::Value>;
}

fn try_reset_for_reading_time_ranges(
    output: &mut av::AssetReaderTrackOutput,
    ranges: &ns::Array<ns::Value>,
) -> bool {
    unsafe extern "C-unwind" {
        fn objc_msgSend();
    }
    let sel = unsafe { objc::sel_reg_name(c"resetForReadingTimeRanges:".as_ptr()) };
    let send: unsafe extern "C-unwind" fn(
        *mut av::AssetReaderTrackOutput,
        &objc::Sel,
        &ns::Array<ns::Value>,
    ) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    ns::try_catch(|| unsafe { send(output as *mut av::AssetReaderTrackOutput, sel, ranges) })
        .is_ok()
}

fn reader_time_range(start: cm::Time, end_time: Option<f64>) -> (cm::TimeRange, Option<f64>) {
    if let Some(end) = end_time
        && end.is_finite()
    {
        let scale = if start.scale > 0 { start.scale } else { 600 };
        let start_secs = start.value as f64 / f64::from(scale);
        let duration_secs = (end - start_secs).max(0.0);
        let raw_ticks = (duration_secs * f64::from(scale)).ceil();
        if raw_ticks.is_finite() && raw_ticks <= (i64::MAX / 2) as f64 {
            let ticks = (raw_ticks as i64).max(1);
            if let Some(end_ticks) = start.value.checked_add(ticks) {
                let actual_end = end_ticks as f64 / f64::from(scale);
                return (
                    cm::TimeRange {
                        start,
                        duration: cm::Time::new(ticks, scale),
                    },
                    Some(actual_end),
                );
            }
        }
    }
    (
        cm::TimeRange {
            start,
            duration: cm::Time::infinity(),
        },
        None,
    )
}

pub struct AVAssetReaderDecoder {
    path: PathBuf,
    pixel_format: cv::PixelFormat,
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
        Self::new_with_keyframe_index_range(path, tokio_handle, start_time, None, keyframe_index)
    }

    pub fn new_with_keyframe_index_range(
        path: PathBuf,
        tokio_handle: TokioHandle,
        start_time: f32,
        end_time: Option<f64>,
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
        let (time_range, bounded_end_secs) = reader_time_range(
            reader_start_time(keyframe_index.as_ref(), start_time),
            end_time,
        );

        let source = Self::open_source(
            &path,
            time_range,
            bounded_end_secs,
            &tokio_handle,
            pixel_format,
            width,
            height,
        )?;

        Ok(Self {
            path,
            pixel_format,
            source,
            width,
            height,
            keyframe_index,
            current_position_secs: seek_time,
        })
    }

    pub fn reset(&mut self, requested_time: f32) -> Result<(), String> {
        self.reset_range(requested_time, None)
    }

    pub fn reset_range(
        &mut self,
        requested_time: f32,
        end_time: Option<f64>,
    ) -> Result<(), String> {
        let seek_time = compute_seek_time(self.keyframe_index.as_ref(), requested_time);
        let (time_range, new_bounded_end_secs) = reader_time_range(
            reader_start_time(self.keyframe_index.as_ref(), requested_time),
            end_time,
        );

        match &mut self.source {
            ReaderSource::Native {
                track_output,
                reader,
                asset,
                bounded_end_secs,
                exhausted,
            } => {
                if !*exhausted
                    && bounded_end_secs.is_some()
                    && reader.status() == av::AssetReaderStatus::Reading
                {
                    for _ in 0..MAX_BOUNDED_DRAIN_PROBES {
                        match track_output.next_sample_buf() {
                            Ok(Some(_)) => {}
                            Ok(None) => {
                                *exhausted = true;
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                }

                if *exhausted
                    && track_output.supports_random_access()
                    && reader.status() == av::AssetReaderStatus::Reading
                {
                    let range_value = TimeRangeValue::with_cm_time_range(time_range);
                    let ranges = ns::Array::from_slice(&[range_value.as_ref()]);
                    if try_reset_for_reading_time_ranges(track_output, &ranges) {
                        *exhausted = false;
                        *bounded_end_secs = new_bounded_end_secs;
                        self.current_position_secs = seek_time;
                        return Ok(());
                    }
                }

                reader.cancel_reading();
                let (new_track_output, new_reader) = Self::start_native_reader(asset, time_range)?;
                *track_output = new_track_output;
                *reader = new_reader;
                *bounded_end_secs = new_bounded_end_secs;
                *exhausted = false;
            }
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(reader) => {
                reader.reset_range(time_range, MAX_BOUNDED_DRAIN_PROBES);
            }
        }

        self.current_position_secs = seek_time;

        Ok(())
    }

    pub fn can_reach(&self, end_time_secs: f64) -> bool {
        match &self.source {
            ReaderSource::Native {
                bounded_end_secs,
                exhausted,
                ..
            } => bounded_end_secs.is_none_or(|end| !*exhausted && end_time_secs <= end),
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(reader) => reader.can_reach(end_time_secs),
        }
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

    fn open_source(
        path: &Path,
        time_range: cm::TimeRange,
        bounded_end_secs: Option<f64>,
        handle: &TokioHandle,
        pixel_format: cv::PixelFormat,
        width: u32,
        height: u32,
    ) -> Result<ReaderSource, String> {
        #[cfg(feature = "scripted")]
        if let Some(state) = crate::scripted::lookup(path) {
            return Ok(ReaderSource::Scripted(crate::scripted::AvfReader::start(
                state, time_range,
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

        let tracks = handle
            .block_on(asset.load_tracks_with_media_type(av::MediaType::video()))
            .map_err(|e| format!("asset.load_tracks_with_media_type: {e}"))?;

        let track = tracks.get(0).map_err(|e| e.to_string())?.retained();

        let output_settings = ns::Dictionary::with_keys_values(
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
        );

        let native_asset = NativeAsset {
            asset,
            track,
            output_settings,
        };
        let (track_output, reader) = Self::start_native_reader(&native_asset, time_range)?;

        Ok(ReaderSource::Native {
            track_output,
            reader,
            asset: native_asset,
            bounded_end_secs,
            exhausted: false,
        })
    }

    fn start_native_reader(
        native_asset: &NativeAsset,
        time_range: cm::TimeRange,
    ) -> Result<(R<av::AssetReaderTrackOutput>, R<av::AssetReader>), String> {
        let mut reader = av::AssetReader::with_asset(&native_asset.asset)
            .map_err(|e| format!("AssetReader::with_asset: {e}"))?;

        reader.set_time_range(time_range);

        let mut reader_track_output = av::AssetReaderTrackOutput::with_track(
            &native_asset.track,
            Some(&native_asset.output_settings),
        )
        .map_err(|e| format!("asset.reader_track_output: {e}"))?;

        reader_track_output.set_always_copies_sample_data(false);
        set_supports_random_access(&mut reader_track_output, true);

        reader
            .add_output(&reader_track_output)
            .map_err(|e| format!("reader.add_output: {e}"))?;

        let started = reader
            .start_reading()
            .map_err(|e| format!("reader.start_reading: {e}"))?;
        if !started {
            return Err(reader.error().map_or_else(
                || "reader.start_reading returned false".to_string(),
                |e| format!("reader.start_reading: {}", e.localized_description()),
            ));
        }

        Ok((reader_track_output, reader))
    }

    pub fn frames(&mut self) -> FramesIter<'_> {
        FramesIter {
            source: &mut self.source,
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

    #[cfg(test)]
    fn native_reader_ptr(&self) -> Option<*const av::AssetReader> {
        match &self.source {
            ReaderSource::Native { reader, .. } => Some(reader.as_ref() as *const av::AssetReader),
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(_) => None,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }
}

struct NativeAsset {
    asset: R<av::UrlAsset>,
    track: R<av::asset::Track>,
    output_settings: R<ns::Dictionary<ns::String, ns::Id>>,
}

enum ReaderSource {
    Native {
        track_output: R<av::AssetReaderTrackOutput>,
        reader: R<av::AssetReader>,
        asset: NativeAsset,
        bounded_end_secs: Option<f64>,
        exhausted: bool,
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
            ReaderSource::Native {
                track_output,
                exhausted,
                ..
            } => match track_output.next_sample_buf() {
                Ok(Some(buf)) => Some(Ok(buf)),
                Ok(None) => {
                    *exhausted = true;
                    None
                }
                Err(error) => Some(Err(error)),
            },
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

    type Keyframes = Vec<(u32, f64)>;

    fn seek_index(keyframes: Keyframes) -> Arc<KeyframeIndex> {
        Arc::new(KeyframeIndex {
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

    fn both_indexes(path: &Path) -> Option<(Option<Keyframes>, Keyframes)> {
        ffmpeg::init().unwrap();
        let mut input = avformat::input(path).ok()?;
        let (stream_index, time_base, fps, indexed) = {
            let stream = input.streams().best(ffmpeg::media::Type::Video)?;
            let rate = stream.avg_frame_rate();
            let fps = f64::from(rate.numerator()) / f64::from(rate.denominator().max(1));
            let duration_secs = ticks_to_secs(stream.duration(), stream.time_base());
            let indexed = container_keyframes(&stream, fps, duration_secs).filter(|_| {
                is_mp4_family(&input) && track_has_no_composition_offsets(path, stream.id())
            });
            (stream.index(), stream.time_base(), fps, indexed)
        };
        let scanned = scan_keyframes(&mut input, stream_index, time_base, fps);
        Some((indexed, scanned))
    }

    #[test]
    fn streams_without_reordering_read_keyframes_from_the_sample_table() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-no-reordering.mp4");
        let (indexed, scanned) = both_indexes(&fixture).unwrap();
        let indexed = indexed.expect("a stream without reordering should use the sample table");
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
    fn composition_offsets_later_in_the_track_fall_back_to_a_packet_scan() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/h264-varying-composition-offset.mp4");
        let (indexed, scanned) = both_indexes(&fixture).unwrap();
        assert!(indexed.is_none());
        let times: Vec<f64> = scanned.iter().map(|(_, secs)| *secs).collect();
        let expected = [0.0, 0.5, 1.5, 2.0, 2.483_333, 2.733_333];
        assert_eq!(times.len(), expected.len());
        for (time, expected) in times.iter().zip(expected) {
            assert!((time - expected).abs() < 1e-3, "{times:?}");
        }
    }

    #[test]
    fn streams_with_reordering_fall_back_to_a_packet_scan() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-decoder-lifecycle.mp4");
        let (indexed, scanned) = both_indexes(&fixture).unwrap();
        assert!(!scanned.is_empty());
        assert!(indexed.is_none());
    }

    #[test]
    fn time_range_value_round_trips_cm_time_range() {
        let range = cm::TimeRange {
            start: cm::Time::new(1234, 600),
            duration: cm::Time::new(789, 600),
        };
        let value = TimeRangeValue::with_cm_time_range(range);
        let decoded = value.cm_time_range_value();
        assert_eq!(
            (
                decoded.start.value,
                decoded.start.scale,
                decoded.duration.value,
                decoded.duration.scale,
            ),
            (
                range.start.value,
                range.start.scale,
                range.duration.value,
                range.duration.scale,
            )
        );
    }

    fn read_frame_fingerprints(
        decoder: &mut AVAssetReaderDecoder,
        limit: usize,
    ) -> Vec<(i64, i32, Vec<u8>)> {
        let mut out = Vec::new();
        for sample in decoder.frames().take(limit) {
            let sample = sample.unwrap();
            let pts = sample.pts();
            let mut buf = sample.image_buf().unwrap().retained();
            unsafe {
                buf.lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY)
                    .result()
                    .unwrap();
            }
            let row_len = buf.width().min(buf.plane_bytes_per_row(0));
            let row =
                unsafe { std::slice::from_raw_parts(buf.plane_base_address(0), row_len) }.to_vec();
            unsafe {
                buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY);
            }
            out.push((pts.value, pts.scale, row));
        }
        out
    }

    #[test]
    fn random_access_reset_range_matches_fresh_readers_across_fixtures() {
        ffmpeg::init().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        for fixture in [
            "tests/fixtures/h264-no-reordering.mp4",
            "tests/fixtures/h264-decoder-lifecycle.mp4",
            "tests/fixtures/h264-varying-composition-offset.mp4",
        ] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture);
            let index = Arc::new(KeyframeIndex::build(&path).unwrap());
            let mut reused = AVAssetReaderDecoder::new_with_keyframe_index_range(
                path.clone(),
                rt.handle().clone(),
                0.0,
                Some(0.35),
                Some(index.clone()),
            )
            .unwrap();
            let initial_reader = reused.native_reader_ptr().unwrap();
            assert!(!reused.can_reach(0.5));
            let _ = read_frame_fingerprints(&mut reused, 100);

            for &(req, end) in &[
                (1.5_f32, Some(1.85_f64)),
                (0.5, Some(0.85)),
                (2.0, Some(2.35)),
                (0.0, None),
            ] {
                reused.reset_range(req, end).unwrap();
                assert_eq!(
                    reused.native_reader_ptr(),
                    Some(initial_reader),
                    "{fixture} req={req} should reuse AVAssetReader"
                );
                let limit = if end.is_some() { 100 } else { 10 };
                let actual = read_frame_fingerprints(&mut reused, limit);
                assert!(!actual.is_empty(), "{fixture} req={req} end={end:?}");

                let mut fresh = AVAssetReaderDecoder::new_with_keyframe_index(
                    path.clone(),
                    rt.handle().clone(),
                    req,
                    Some(index.clone()),
                )
                .unwrap();
                let expected = read_frame_fingerprints(&mut fresh, actual.len());
                assert_eq!(actual, expected, "{fixture} req={req} end={end:?}");
            }
        }
    }

    #[test]
    fn partial_drain_reuses_reader_and_rejected_reset_recreates_it() {
        ffmpeg::init().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264-no-reordering.mp4");
        let index = Arc::new(KeyframeIndex::build(&path).unwrap());

        let mut decoder = AVAssetReaderDecoder::new_with_keyframe_index_range(
            path.clone(),
            rt.handle().clone(),
            0.0,
            Some(0.08),
            Some(index.clone()),
        )
        .unwrap();
        let initial_reader = decoder.native_reader_ptr().unwrap();

        let first_only = read_frame_fingerprints(&mut decoder, 1);
        assert_eq!(first_only.len(), 1);
        decoder.reset_range(1.5, Some(1.65)).unwrap();
        assert_eq!(
            decoder.native_reader_ptr(),
            Some(initial_reader),
            "draining <= 2 remaining bounded samples should reuse AVAssetReader"
        );
        let reused_frames = read_frame_fingerprints(&mut decoder, 100);
        assert!(!reused_frames.is_empty());

        let mut fresh = AVAssetReaderDecoder::new_with_keyframe_index(
            path.clone(),
            rt.handle().clone(),
            1.5,
            Some(index.clone()),
        )
        .unwrap();
        assert_eq!(
            reused_frames,
            read_frame_fingerprints(&mut fresh, reused_frames.len())
        );

        let mut rejected = AVAssetReaderDecoder::new_with_keyframe_index_range(
            path.clone(),
            rt.handle().clone(),
            0.0,
            Some(0.35),
            Some(index),
        )
        .unwrap();
        let before_ptr = rejected.native_reader_ptr().unwrap();
        match &mut rejected.source {
            ReaderSource::Native {
                track_output,
                exhausted,
                ..
            } => {
                let range = cm::TimeRange {
                    start: cm::Time::new(0, 600),
                    duration: cm::Time::new(60, 600),
                };
                let value = TimeRangeValue::with_cm_time_range(range);
                let ranges = ns::Array::from_slice(&[value.as_ref()]);
                assert!(!try_reset_for_reading_time_ranges(track_output, &ranges));
                *exhausted = true;
            }
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(_) => unreachable!(),
        }
        rejected.reset_range(1.0, Some(1.2)).unwrap();
        assert_ne!(rejected.native_reader_ptr(), Some(before_ptr));
        assert!(!read_frame_fingerprints(&mut rejected, 10).is_empty());

        let (unbounded_range, unbounded_end) =
            reader_time_range(cm::Time::new(0, 600), Some(f64::INFINITY));
        assert!(unbounded_range.duration.is_pos_infinity());
        assert!(unbounded_end.is_none());
        let (nan_range, nan_end) = reader_time_range(cm::Time::new(0, 600), Some(f64::NAN));
        assert!(nan_range.duration.is_pos_infinity());
        assert!(nan_end.is_none());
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
                Some(indexed) if *indexed == scanned => "identical",
                Some(indexed) if indexed.iter().all(|keyframe| scanned.contains(keyframe)) => {
                    "subset"
                }
                Some(_) => {
                    mismatches.push(file.to_string());
                    "mismatch"
                }
            };
            println!(
                "{file}: outcome={outcome} container={:?} scan={}",
                indexed.as_ref().map(Vec::len),
                scanned.len()
            );
        }
        assert!(
            mismatches.is_empty(),
            "index differs from scan: {mismatches:#?}"
        );
    }
}
