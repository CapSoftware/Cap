use std::path::{Path, PathBuf};
use std::sync::Arc;

use cidre::{
    arc::{self, R},
    av::{self},
    cm,
    cv::{self},
    ns, objc,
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

// A seek reads a window from the keyframe to just past the request, with
// random access enabled, so the next seek can move the same reader and its
// decompression session to a new range instead of building both again. The
// output only accepts a new range once the current one is read to its end, so
// the window stops a frame past the request to keep that drain short.
//
// The reader trims a frame that straddles a range edge and vends the rest of
// it again at the start of the next range. Ending the window half a track tick
// past a tick means no real frame starts there, so a sample at exactly the old
// window end after reading on is always that leftover.
const MAX_DRAINED_SAMPLES: usize = 8;

fn seek_window(
    keyframe_index: &KeyframeIndex,
    requested_time: f32,
    track_end: cm::Time,
) -> Option<cm::TimeRange> {
    let numerator = i64::from(keyframe_index.time_base.numerator());
    let denominator = keyframe_index.time_base.denominator();
    if numerator <= 0 || denominator <= 0 || denominator > i32::MAX / 2 {
        return None;
    }
    let start = keyframe_index.exact_time(seek_keyframe_time(keyframe_index, requested_time)?);
    let frame_secs = 1.0 / keyframe_index.fps().max(1.0);
    let target = f64::from(requested_time) + frame_secs;
    let ticks = (target * f64::from(denominator) / numerator as f64).floor() as i64;
    let end = cm::Time::min(
        cm::Time::new((2 * ticks + 1) * numerator, 2 * denominator),
        track_end,
    );
    (start < end).then_some(cm::TimeRange {
        start,
        duration: end.sub(start),
    })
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
        let range = cm::TimeRange {
            start: reader_start_time(keyframe_index.as_ref(), start_time),
            duration: cm::Time::infinity(),
        };

        #[cfg(feature = "scripted")]
        if let Some(state) = crate::scripted::lookup(&path) {
            return Ok(Self {
                path,
                pixel_format,
                source: ReaderSource::Scripted(crate::scripted::AvfReader::start(
                    state,
                    range.start,
                )),
                width,
                height,
                keyframe_index,
                current_position_secs: seek_time,
            });
        }

        let track = NativeTrack::load(&path, &tokio_handle, pixel_format, width, height)?;
        let reader = track.start_reader(range, false)?;

        Ok(Self {
            path,
            pixel_format,
            source: ReaderSource::Native { track, reader },
            width,
            height,
            keyframe_index,
            current_position_secs: seek_time,
        })
    }

    pub fn reset(&mut self, requested_time: f32) -> Result<(), String> {
        let seek_time = compute_seek_time(self.keyframe_index.as_ref(), requested_time);
        let start = reader_start_time(self.keyframe_index.as_ref(), requested_time);

        match &mut self.source {
            ReaderSource::Native { track, reader } => {
                let window = self
                    .keyframe_index
                    .as_deref()
                    .and_then(|index| seek_window(index, requested_time, track.end));
                match window {
                    Some(window) if reader.move_to(window) => {}
                    Some(window) => {
                        reader.cancel_reading();
                        *reader = track.start_reader(window, true)?;
                    }
                    None => {
                        reader.cancel_reading();
                        let range = cm::TimeRange {
                            start,
                            duration: cm::Time::infinity(),
                        };
                        *reader = track.start_reader(range, false)?;
                    }
                }
            }
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(reader) => {
                let state = crate::scripted::lookup(&self.path)
                    .ok_or_else(|| format!("No script for {:?}", self.path))?;
                *reader = crate::scripted::AvfReader::start(state, start);
            }
        }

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

    pub fn frames(&mut self) -> FramesIter<'_> {
        FramesIter {
            source: &mut self.source,
        }
    }

    /// Why the reader stopped vending, when it failed instead of reaching the
    /// end of its range. A failed reader never vends again.
    pub fn failure(&self) -> Option<String> {
        match &self.source {
            ReaderSource::Native { reader, .. } => reader.failure(),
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

struct NativeTrack {
    asset: R<av::UrlAsset>,
    end: cm::Time,
    track: R<av::asset::Track>,
    output_settings: R<ns::Dictionary<ns::String, ns::Id>>,
}

impl NativeTrack {
    fn load(
        path: &Path,
        handle: &TokioHandle,
        pixel_format: cv::PixelFormat,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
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

        let track = tracks.get(0).map_err(|e| e.to_string())?;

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

        let range = track.time_range();
        Ok(Self {
            asset,
            end: range.start.add(range.duration),
            track,
            output_settings,
        })
    }

    /// A seek window reads with random access, so the reader can be moved to
    /// a later seek, and reads on to the end of the track past its range.
    fn start_reader(
        &self,
        range: cm::TimeRange,
        seek_window: bool,
    ) -> Result<NativeReader, String> {
        let mut reader = av::AssetReader::with_asset(&self.asset)
            .map_err(|e| format!("AssetReader::with_asset: {e}"))?;

        reader.set_time_range(range);

        let mut track_output =
            av::AssetReaderTrackOutput::with_track(&self.track, Some(&self.output_settings))
                .map_err(|e| format!("asset.reader_track_output: {e}"))?;

        track_output.set_always_copies_sample_data(false);
        if seek_window {
            set_supports_random_access(&mut track_output);
        }

        reader
            .add_output(&track_output)
            .map_err(|e| format!("reader.add_output: {e}"))?;

        reader
            .start_reading()
            .map_err(|e| format!("reader.start_reading: {e}"))?;

        Ok(NativeReader {
            reader,
            track_output,
            track_end: self.end,
            window_end: seek_window.then(|| range.start.add(range.duration)),
            exhausted: false,
            leftover_at: None,
            reset_error: None,
        })
    }
}

fn set_supports_random_access(output: &mut av::AssetReaderTrackOutput) {
    #[link(name = "objc", kind = "dylib")]
    unsafe extern "C" {
        fn objc_msgSend();
    }

    // Must be set before the reader starts; it only throws after that.
    unsafe {
        let send: unsafe extern "C" fn(&mut av::AssetReaderTrackOutput, &objc::Sel, bool) =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        send(
            output,
            objc::sel_reg_name(c"setSupportsRandomAccess:".as_ptr()),
            true,
        );
    }
}

enum ResetRangeError {
    NotReading(av::AssetReaderStatus),
    Exception(&'static ns::Exception),
}

struct NativeReader {
    reader: R<av::AssetReader>,
    track_output: R<av::AssetReaderTrackOutput>,
    track_end: cm::Time,
    window_end: Option<cm::Time>,
    exhausted: bool,
    leftover_at: Option<cm::Time>,
    reset_error: Option<String>,
}

impl NativeReader {
    fn failure(&self) -> Option<String> {
        if self.reader.status() == av::AssetReaderStatus::Failed {
            return Some(self.reader.error().map_or_else(
                || "unknown error".to_string(),
                |error| format!("{} ({})", error.localized_description(), error.code()),
            ));
        }
        self.reset_error.clone()
    }

    // AVAssetReader only takes new ranges while it is still reading and after
    // the output has returned NULL for the current range.
    fn reset_ranges(&mut self, range: cm::TimeRange) -> Result<(), ResetRangeError> {
        let status = self.reader.status();
        if status != av::AssetReaderStatus::Reading {
            return Err(ResetRangeError::NotReading(status));
        }
        let value = ns::Value::with_cm_time_range(&range);
        let ranges = ns::Array::from_slice(&[value.as_ref()]);
        if let Err(exception) =
            ns::try_catch(|| self.track_output.reset_for_reading_time_ranges(&ranges))
        {
            return Err(ResetRangeError::Exception(exception));
        }
        self.exhausted = false;
        self.reset_error = None;
        Ok(())
    }

    fn move_to(&mut self, window: cm::TimeRange) -> bool {
        if self.window_end.is_none() {
            return false;
        }
        self.leftover_at = None;
        let mut drained = 0;
        while !self.exhausted {
            if drained == MAX_DRAINED_SAMPLES {
                return false;
            }
            match self.track_output.next_sample_buf() {
                Ok(Some(_)) => drained += 1,
                Ok(None) => self.exhausted = true,
                Err(_) => return false,
            }
        }
        if self.reset_ranges(window).is_err() {
            return false;
        }
        self.window_end = Some(window.start.add(window.duration));
        true
    }

    fn next_sample_buf(&mut self) -> Option<ns::ExResult<'static, R<cm::SampleBuf>>> {
        loop {
            match self.track_output.next_sample_buf() {
                Ok(Some(buf)) => {
                    if self.leftover_at.take() == Some(buf.pts()) {
                        continue;
                    }
                    return Some(Ok(buf));
                }
                Ok(None) => {
                    self.exhausted = true;
                    let window_end = self.window_end.filter(|end| *end < self.track_end)?;
                    // A random-access range that runs past the track vends
                    // its last frame a second time at the track's end.
                    let rest = cm::TimeRange {
                        start: window_end,
                        duration: self.track_end.sub(window_end),
                    };
                    match self.reset_ranges(rest) {
                        Ok(()) => {
                            self.window_end = None;
                            self.leftover_at = Some(window_end);
                        }
                        Err(ResetRangeError::Exception(exception)) => {
                            self.window_end = None;
                            self.reset_error = Some(format!(
                                "reset_for_reading_time_ranges failed: {exception:?}"
                            ));
                            return Some(Err(exception));
                        }
                        Err(ResetRangeError::NotReading(status)) => {
                            self.window_end = None;
                            if status != av::AssetReaderStatus::Failed {
                                self.reset_error = Some(format!(
                                    "reader stopped with status {status:?} before extending seek window"
                                ));
                            }
                            return None;
                        }
                    }
                }
                Err(e) => return Some(Err(e)),
            }
        }
    }

    fn cancel_reading(&mut self) {
        self.reader.cancel_reading();
    }
}

enum ReaderSource {
    Native {
        track: NativeTrack,
        reader: NativeReader,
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
            ReaderSource::Native { reader, .. } => reader.next_sample_buf(),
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

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    fn pts_secs(buf: &cm::SampleBuf) -> f64 {
        buf.pts().as_secs()
    }

    fn read_to_end(decoder: &mut AVAssetReaderDecoder) -> Vec<f64> {
        let times = decoder
            .frames()
            .map(|frame| pts_secs(&frame.unwrap()))
            .collect();
        assert_eq!(decoder.failure(), None);
        times
    }

    fn read_through(decoder: &mut AVAssetReaderDecoder, time: f32) -> Vec<f64> {
        let mut times = Vec::new();
        for frame in decoder.frames() {
            let secs = pts_secs(&frame.unwrap());
            times.push(secs);
            if secs + 1e-6 >= f64::from(time) {
                break;
            }
        }
        times
    }

    fn native_reader(decoder: &AVAssetReaderDecoder) -> *const av::AssetReader {
        match &decoder.source {
            ReaderSource::Native { reader, .. } => &*reader.reader,
            #[cfg(feature = "scripted")]
            ReaderSource::Scripted(_) => panic!("expected a native reader"),
        }
    }

    fn open(name: &str, start: f32) -> (tokio::runtime::Runtime, AVAssetReaderDecoder) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let decoder =
            AVAssetReaderDecoder::new_at_position(fixture(name), runtime.handle().clone(), start)
                .unwrap();
        (runtime, decoder)
    }

    fn expected_from(name: &str, time: f32) -> Vec<f64> {
        let (_runtime, mut decoder) = open(name, time);
        read_to_end(&mut decoder)
    }

    fn keyframe_at_or_before(decoder: &AVAssetReaderDecoder, time: f32) -> f64 {
        seek_keyframe_time(decoder.keyframe_index().unwrap(), time).unwrap()
    }

    #[test]
    fn random_seeks_reuse_one_reader_and_land_on_their_keyframes() {
        for name in ["h264-no-reordering.mp4", "h264-decoder-lifecycle.mp4"] {
            let (_runtime, mut decoder) = open(name, 0.0);
            let full = expected_from(name, 0.0);
            let mut reused = None;
            for time in [1.7f32, 0.2, 2.6, 0.9, 1.0, 0.0, 2.95, 1.45, 0.6] {
                decoder.reset(time).unwrap();
                let reader = native_reader(&decoder);
                assert_eq!(*reused.get_or_insert(reader), reader, "{name} at {time}");

                let times = read_through(&mut decoder, time);
                let keyframe = keyframe_at_or_before(&decoder, time);
                assert!((times[0] - keyframe).abs() < 1e-6, "{name} at {time}");
                let first = full.iter().position(|t| (t - times[0]).abs() < 1e-6);
                let first = first.unwrap_or_else(|| panic!("{name} at {time}: {times:?}"));
                assert_eq!(times, full[first..first + times.len()], "{name} at {time}");
                assert_eq!(decoder.failure(), None);
            }
        }
    }

    #[test]
    fn reading_on_past_a_seek_window_matches_a_fresh_read_to_the_end() {
        for name in ["h264-no-reordering.mp4", "h264-decoder-lifecycle.mp4"] {
            for time in [0.0f32, 0.3, 1.1, 1.5, 1.98] {
                let (_runtime, mut decoder) = open(name, 0.0);
                decoder.reset(2.5).unwrap();
                read_through(&mut decoder, 2.5);
                decoder.reset(time).unwrap();
                let keyframe = keyframe_at_or_before(&decoder, time) as f32;
                assert_eq!(
                    read_to_end(&mut decoder),
                    expected_from(name, keyframe),
                    "{name} at {time}"
                );
            }
        }
    }

    #[test]
    fn seeking_after_a_sequential_read_returns_to_random_access() {
        let name = "h264-no-reordering.mp4";
        let (_runtime, mut decoder) = open(name, 0.0);
        let sequential = read_to_end(&mut decoder);
        assert_eq!(sequential.len(), 90);

        decoder.reset(1.2).unwrap();
        let reader = native_reader(&decoder);
        assert_eq!(read_through(&mut decoder, 1.2)[0], 1.0);
        decoder.reset(0.4).unwrap();
        assert_eq!(native_reader(&decoder), reader);
        assert_eq!(read_through(&mut decoder, 0.4)[0], 0.0);

        decoder.reset(2.1).unwrap();
        assert_eq!(read_to_end(&mut decoder), expected_from(name, 2.0));
        decoder.reset(0.7).unwrap();
        assert_eq!(read_to_end(&mut decoder), expected_from(name, 0.5));
    }

    #[test]
    fn failing_to_extend_seek_window_reports_failure() {
        let (_runtime, mut decoder) = open("h264-no-reordering.mp4", 0.0);
        decoder.reset(0.6).unwrap();
        assert!(!read_through(&mut decoder, 0.6).is_empty());
        decoder.source.cancel_reading();
        let remaining: Vec<_> = decoder.frames().collect();
        assert!(remaining.is_empty());
        let failure = decoder
            .failure()
            .expect("stopping before extending seek window must report a cause");
        assert!(
            failure.contains("Cancelled"),
            "unexpected failure: {failure}"
        );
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
