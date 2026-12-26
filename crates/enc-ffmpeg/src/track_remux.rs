use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use ffmpeg::format as avformat;

const ALIGN_EPS_SECS: f64 = 0.002;
const FIRST_FRAME_SLACK_SECS: f64 = 0.05;
const END_EPS_SECS: f64 = 1e-6;
const MAX_SOURCE_OVERRUN_SECS: f64 = 0.5;
const MAX_REORDER_PACKETS: usize = 16;
const FALLBACK_TIMESCALE: i32 = 90_000;
const SEEK_MARGIN_US: i64 = 2_000;
const PROGRESS_PACKET_STRIDE: u64 = 32;
const FPS_MATCH_REL_TOL: f64 = 0.015;

#[derive(Debug, Clone)]
pub struct VideoRemuxClip {
    pub source: PathBuf,
    pub source_start_secs: f64,
    pub source_end_secs: f64,
    pub output_start_secs: f64,
    pub output_end_secs: f64,
    pub source_nominal_fps: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoTrackRemuxStats {
    pub packets_written: u64,
    pub clips_copied: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoTrackRemuxOutcome {
    Copied(VideoTrackRemuxStats),
    Fallback(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoTrackRemuxError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for VideoTrackRemuxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "Export cancelled"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for VideoTrackRemuxError {}

enum PacketSource {
    File(avformat::context::Input),
    Segmented(crate::SegmentedInput),
}

impl PacketSource {
    fn open(path: &Path) -> Result<Self, String> {
        if path.is_dir() {
            open_fragmented_dir(path).map(Self::Segmented)
        } else if crate::decode_limit::decode_pixel_limit().is_some() {
            crate::decode_limit::open_input(path)
                .map(Self::File)
                .map_err(|error| format!("open {}: {error}", path.display()))
        } else {
            crate::remux::open_input_without_rate_analysis(path)
                .map(Self::File)
                .map_err(|error| format!("open {}: {error}", path.display()))
        }
    }

    fn input(&self) -> &avformat::context::Input {
        match self {
            Self::File(input) => input,
            Self::Segmented(input) => input.input(),
        }
    }

    fn read_packet(&mut self, packet: &mut ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        match self {
            Self::File(input) => packet.read(input),
            Self::Segmented(input) => input.read_packet(packet),
        }
    }

    fn seek_us(&mut self, timestamp_us: i64) -> Result<(), ffmpeg::Error> {
        let timestamp_us = timestamp_us.max(0);
        let target =
            ffmpeg::Rescale::rescale(&timestamp_us, (1, 1_000_000), ffmpeg::rescale::TIME_BASE);
        match self {
            Self::File(input) => input.seek(target, ..target),
            Self::Segmented(input) => input.seek(target),
        }
    }
}

fn open_fragmented_dir(dir: &Path) -> Result<crate::SegmentedInput, String> {
    let init = dir.join("init.mp4");
    if !init.is_file() {
        return Err(format!("init.mp4 missing in {}", dir.display()));
    }
    let mut fragments = std::fs::read_dir(dir)
        .map_err(|error| format!("read {}: {error}", dir.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("read {}: {error}", dir.display()))?;
    fragments.retain(|path| {
        path.extension().is_some_and(|ext| ext == "m4s")
            && !path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"._"))
    });
    crate::fragment_order::sort_fragment_paths(&mut fragments);
    if fragments.is_empty() {
        return Err(format!("no .m4s fragments in {}", dir.display()));
    }
    crate::SegmentedInput::open(
        std::iter::once(init.as_path()).chain(fragments.iter().map(PathBuf::as_path)),
    )
    .map_err(|error| format!("open fragmented {}: {error}", dir.display()))
}

#[derive(Clone, PartialEq, Eq)]
struct StreamCompatibilityKey {
    codec_id: ffmpeg::codec::Id,
    width: i32,
    height: i32,
    format: i32,
    profile: i32,
    extradata: Vec<u8>,
    color_range: ffmpeg::ffi::AVColorRange,
    color_primaries: ffmpeg::ffi::AVColorPrimaries,
    color_trc: ffmpeg::ffi::AVColorTransferCharacteristic,
    color_space: ffmpeg::ffi::AVColorSpace,
    chroma_location: ffmpeg::ffi::AVChromaLocation,
    sample_aspect_ratio: (i32, i32),
}

struct OpenedSource {
    path: PathBuf,
    input: PacketSource,
    stream_index: usize,
    time_base: ffmpeg::Rational,
    avg_frame_rate: ffmpeg::Rational,
    codec_tag: u32,
    video_delay: i32,
    duration_secs: Option<f64>,
    key: StreamCompatibilityKey,
    at_start: bool,
}

impl OpenedSource {
    fn open(path: &Path) -> Result<Result<Self, &'static str>, VideoTrackRemuxError> {
        let Ok(input) = PacketSource::open(path) else {
            return Ok(Err("could not open source video for stream-copy"));
        };
        let Some(stream) = input.input().streams().best(ffmpeg::media::Type::Video) else {
            return Ok(Err("source has no video stream"));
        };
        let stream_index = stream.index();
        let time_base = stream.time_base();
        if time_base.numerator() <= 0 || time_base.denominator() <= 0 {
            return Ok(Err("source video has invalid time base"));
        }
        let avg_frame_rate = stream.avg_frame_rate();
        let parameters = stream.parameters();
        let codec_id = parameters.id();
        if !matches!(codec_id, ffmpeg::codec::Id::H264 | ffmpeg::codec::Id::HEVC) {
            return Ok(Err("video codec is not supported for MP4 stream-copy"));
        }
        let raw = unsafe { &*parameters.as_ptr() };
        if raw.width <= 0 || raw.height <= 0 {
            return Ok(Err("source video has invalid dimensions"));
        }
        if raw.format < 0 {
            return Ok(Err("source video has unknown pixel format"));
        }
        if stream_has_non_identity_display_matrix(raw) {
            return Ok(Err("source video has a non-identity display matrix"));
        }
        if raw.extradata.is_null() || raw.extradata_size <= 0 {
            return Ok(Err("source video lacks MP4 extradata"));
        }
        let extradata = unsafe {
            std::slice::from_raw_parts(raw.extradata, raw.extradata_size as usize).to_vec()
        };
        if !has_mp4_extradata(codec_id, &extradata) {
            return Ok(Err("source video bitstream is not MP4-framed"));
        }

        let duration_secs = probe_stream_duration_secs(input.input(), &stream);
        let key = StreamCompatibilityKey {
            codec_id,
            width: raw.width,
            height: raw.height,
            format: raw.format,
            profile: raw.profile,
            extradata,
            color_range: raw.color_range,
            color_primaries: raw.color_primaries,
            color_trc: raw.color_trc,
            color_space: raw.color_space,
            chroma_location: raw.chroma_location,
            sample_aspect_ratio: normalized_sar(raw.sample_aspect_ratio),
        };
        let codec_tag = raw.codec_tag;
        let video_delay = raw.video_delay;

        Ok(Ok(Self {
            path: path.to_path_buf(),
            input,
            stream_index,
            time_base,
            avg_frame_rate,
            codec_tag,
            video_delay,
            duration_secs,
            key,
            at_start: true,
        }))
    }

    fn rewind_to_start(&mut self) -> Result<(), &'static str> {
        if self.at_start {
            return Ok(());
        }
        self.input = PacketSource::open(&self.path).map_err(|_| "could not reopen source video")?;
        self.at_start = true;
        Ok(())
    }
}

fn has_mp4_extradata(codec_id: ffmpeg::codec::Id, extradata: &[u8]) -> bool {
    match codec_id {
        ffmpeg::codec::Id::H264 => extradata.len() >= 7 && extradata[0] == 1,
        ffmpeg::codec::Id::HEVC => extradata.len() >= 23 && extradata[0] == 1,
        _ => false,
    }
}

fn normalized_sar(sar: ffmpeg::ffi::AVRational) -> (i32, i32) {
    if sar.num <= 0 || sar.den <= 0 {
        return (1, 1);
    }
    let divisor = gcd(sar.num as u64, sar.den as u64) as i32;
    (sar.num / divisor, sar.den / divisor)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a.max(1)
}

fn stream_has_non_identity_display_matrix(parameters: &ffmpeg::ffi::AVCodecParameters) -> bool {
    const IDENTITY: [i32; 9] = [1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30];
    unsafe {
        let side_data = ffmpeg::ffi::av_packet_side_data_get(
            parameters.coded_side_data,
            parameters.nb_coded_side_data,
            ffmpeg::ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        );
        if side_data.is_null() || (*side_data).data.is_null() {
            return false;
        }
        if (*side_data).size < 9 * std::mem::size_of::<i32>() {
            return true;
        }
        std::slice::from_raw_parts((*side_data).data.cast::<i32>(), 9) != IDENTITY
    }
}

fn probe_stream_duration_secs(
    input: &avformat::context::Input,
    stream: &avformat::stream::Stream,
) -> Option<f64> {
    let stream_duration = stream.duration();
    let time_base = stream.time_base();
    if stream_duration > 0 && time_base.numerator() > 0 && time_base.denominator() > 0 {
        return Some(ticks_to_secs(stream_duration, time_base));
    }
    let container_duration = input.duration();
    (container_duration > 0).then(|| container_duration as f64 / 1_000_000.0)
}

fn ticks_to_secs(ticks: i64, time_base: ffmpeg::Rational) -> f64 {
    ticks as f64 * f64::from(time_base.numerator()) / f64::from(time_base.denominator())
}

fn secs_to_ticks(secs: f64, time_base: ffmpeg::Rational) -> i64 {
    (secs * f64::from(time_base.denominator()) / f64::from(time_base.numerator())).round() as i64
}

fn rescale_ts(value: i64, from: ffmpeg::Rational, to: ffmpeg::Rational) -> i64 {
    if from == to {
        return value;
    }
    unsafe {
        ffmpeg::ffi::av_rescale_q_rnd(
            value,
            from.into(),
            to.into(),
            ffmpeg::ffi::AVRounding::AV_ROUND_NEAR_INF,
        )
    }
}

fn is_discard_packet(packet: &ffmpeg::Packet) -> bool {
    let flags = unsafe { (*ffmpeg::packet::Ref::as_ptr(packet)).flags };
    flags & ffmpeg::ffi::AV_PKT_FLAG_DISCARD != 0
}

fn extract_pts_dts(
    packet: &ffmpeg::Packet,
    saw_reordering: bool,
) -> Result<(i64, i64), &'static str> {
    if packet.is_corrupt() || is_discard_packet(packet) || packet.size() == 0 {
        return Err("unusable video packet");
    }
    let Some(pts) = packet.pts() else {
        return Err("video packet missing PTS");
    };
    let dts = match packet.dts() {
        Some(dts) => dts,
        None if !saw_reordering => pts,
        None => return Err("reordered video packet missing DTS"),
    };
    if pts < dts {
        return Err("video packet has PTS < DTS");
    }
    Ok((pts, dts))
}

struct VideoPacketReader<'a> {
    input: &'a mut PacketSource,
    stream_index: usize,
    cancel: &'a AtomicBool,
    buffered: VecDeque<ffmpeg::Packet>,
    eof: bool,
}

impl<'a> VideoPacketReader<'a> {
    fn new(input: &'a mut PacketSource, stream_index: usize, cancel: &'a AtomicBool) -> Self {
        Self {
            input,
            stream_index,
            cancel,
            buffered: VecDeque::new(),
            eof: false,
        }
    }

    fn push_front(&mut self, packet: ffmpeg::Packet) {
        self.buffered.push_front(packet);
    }

    fn read_one_from_input(&mut self) -> Result<Option<ffmpeg::Packet>, VideoTrackRemuxError> {
        if self.eof {
            return Ok(None);
        }
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(VideoTrackRemuxError::Cancelled);
            }
            let mut packet = ffmpeg::Packet::empty();
            match self.input.read_packet(&mut packet) {
                Ok(()) => {
                    if packet.stream() == self.stream_index {
                        return Ok(Some(packet));
                    }
                }
                Err(ffmpeg::Error::Eof) => {
                    self.eof = true;
                    return Ok(None);
                }
                Err(ffmpeg::Error::Exit) => {
                    return Err(VideoTrackRemuxError::Cancelled);
                }
                Err(error) => {
                    return Err(VideoTrackRemuxError::Failed(format!(
                        "Reading source video packet failed: {error}"
                    )));
                }
            }
        }
    }

    fn next_packet(&mut self) -> Result<Option<ffmpeg::Packet>, VideoTrackRemuxError> {
        if let Some(packet) = self.buffered.pop_front() {
            return Ok(Some(packet));
        }
        self.read_one_from_input()
    }

    fn peek(&mut self, index: usize) -> Result<Option<&ffmpeg::Packet>, VideoTrackRemuxError> {
        while self.buffered.len() <= index {
            match self.read_one_from_input()? {
                Some(packet) => self.buffered.push_back(packet),
                None => return Ok(None),
            }
        }
        Ok(self.buffered.get(index))
    }
}

#[derive(Clone, Copy)]
enum ClipTimestampMode {
    UniformShift(i64),
    NonBFrameClampedFirst { first_pts_ticks: i64, shift: i64 },
}

struct ClipStartPacket {
    packet: ffmpeg::Packet,
    pts: i64,
    dts: i64,
    mode: ClipTimestampMode,
}

enum ClipStartLookup {
    Found(ClipStartPacket),
    Fallback(&'static str),
}

struct RemuxOutput<'a> {
    path_to_index: &'a HashMap<PathBuf, usize>,
    sources: &'a mut [OpenedSource],
    octx: &'a mut avformat::context::Output,
    out_tb: ffmpeg::Rational,
    avg_frame_rate: ffmpeg::Rational,
    cancel: &'a AtomicBool,
}

struct ClipStartContext {
    in_tb: ffmpeg::Rational,
    out_tb: ffmpeg::Rational,
    clip_out_start_ticks: i64,
    src_start_out_ticks: i64,
}

struct ReorderingState {
    saw_reordering: bool,
    used_non_bframe_assumption: bool,
}

struct PendingOutPacket {
    packet: ffmpeg::Packet,
    out_pts: i64,
    out_dts: i64,
    out_duration: i64,
}

fn write_out_packet(
    octx: &mut avformat::context::Output,
    mut pending: PendingOutPacket,
) -> Result<(), VideoTrackRemuxError> {
    pending.packet.set_stream(0);
    pending.packet.set_position(-1);
    pending.packet.set_pts(Some(pending.out_pts));
    pending.packet.set_dts(Some(pending.out_dts));
    pending.packet.set_duration(pending.out_duration.max(0));
    pending.packet.write_interleaved(octx).map_err(|error| {
        VideoTrackRemuxError::Failed(format!("Writing video packet failed: {error}"))
    })
}

fn validate_clips(clips: &[VideoRemuxClip]) -> Result<(), &'static str> {
    if clips.is_empty() {
        return Err("no video clips to stream-copy");
    }
    for (index, clip) in clips.iter().enumerate() {
        if !clip.source_start_secs.is_finite()
            || !clip.source_end_secs.is_finite()
            || !clip.output_start_secs.is_finite()
            || !clip.output_end_secs.is_finite()
        {
            return Err("non-finite clip timestamp");
        }
        if clip.source_start_secs < 0.0
            || clip.source_end_secs <= clip.source_start_secs
            || clip.output_start_secs < 0.0
            || clip.output_end_secs <= clip.output_start_secs
        {
            return Err("invalid clip time range");
        }
        let source_duration = clip.source_end_secs - clip.source_start_secs;
        let output_duration = clip.output_end_secs - clip.output_start_secs;
        if (source_duration - output_duration).abs() > 1e-4 {
            return Err("clip timescale is not 1.0");
        }
        if index > 0 {
            let previous = &clips[index - 1];
            if (clip.output_start_secs - previous.output_end_secs).abs() > 1e-4 {
                return Err("clips are not contiguous on the output timeline");
            }
        }
    }
    Ok(())
}

fn normalized_output_codec_tag(codec_id: ffmpeg::codec::Id, source_tag: u32) -> u32 {
    match codec_id {
        ffmpeg::codec::Id::H264 => 0,
        ffmpeg::codec::Id::HEVC => {
            let hvc1 = u32::from_le_bytes(*b"hvc1");
            let hev1 = u32::from_le_bytes(*b"hev1");
            if source_tag == hvc1 || source_tag == hev1 {
                source_tag
            } else {
                0
            }
        }
        _ => 0,
    }
}

// Real Cap Studio VFR captures average well below their recorded nominal rate
// whenever the screen is static, while stale or defaulted metadata can understate
// a higher-rate stream, so the higher of the two is compared within 1.5% to
// absorb 1000/1001 NTSC rates and short-clip MP4 duration rounding while still
// rejecting distinct integer rates (even 59 vs 60 at 1.67% and 24 vs 25 at 4%).
fn source_fps_matches_target(
    avg_frame_rate: ffmpeg::Rational,
    source_nominal_fps: Option<u32>,
    target_fps: u32,
) -> bool {
    if target_fps == 0 {
        return false;
    }
    let avg_fps = (avg_frame_rate.numerator() > 0 && avg_frame_rate.denominator() > 0)
        .then(|| f64::from(avg_frame_rate.numerator()) / f64::from(avg_frame_rate.denominator()));
    let nominal_fps = source_nominal_fps.filter(|&fps| fps > 0).map(f64::from);
    let Some(effective_fps) = (match (avg_fps, nominal_fps) {
        (Some(avg), Some(nominal)) => Some(avg.max(nominal)),
        (Some(avg), None) => Some(avg),
        (None, Some(nominal)) => Some(nominal),
        (None, None) => None,
    }) else {
        return false;
    };
    let target = f64::from(target_fps);
    (effective_fps - target).abs() <= target * FPS_MATCH_REL_TOL
}

pub fn remux_video_track_clips(
    clips: &[VideoRemuxClip],
    output_path: &Path,
    target_fps: Option<u32>,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(f64),
) -> Result<VideoTrackRemuxOutcome, VideoTrackRemuxError> {
    let _ = ffmpeg::init();
    if cancel.load(Ordering::Relaxed) {
        return Err(VideoTrackRemuxError::Cancelled);
    }
    if let Err(reason) = validate_clips(clips) {
        return Ok(VideoTrackRemuxOutcome::Fallback(reason));
    }

    let mut path_to_index: HashMap<PathBuf, usize> = HashMap::new();
    let mut sources: Vec<OpenedSource> = Vec::new();
    for clip in clips {
        if cancel.load(Ordering::Relaxed) {
            return Err(VideoTrackRemuxError::Cancelled);
        }
        if path_to_index.contains_key(&clip.source) {
            continue;
        }
        match OpenedSource::open(&clip.source)? {
            Ok(source) => {
                if let Some(first) = sources.first()
                    && source.key != first.key
                {
                    return Ok(VideoTrackRemuxOutcome::Fallback(
                        "mismatched video stream parameters across segments",
                    ));
                }
                let index = sources.len();
                path_to_index.insert(clip.source.clone(), index);
                sources.push(source);
            }
            Err(reason) => return Ok(VideoTrackRemuxOutcome::Fallback(reason)),
        }
    }

    for clip in clips {
        let source = &sources[path_to_index[&clip.source]];
        if let Some(target_fps) = target_fps
            && !source_fps_matches_target(
                source.avg_frame_rate,
                clip.source_nominal_fps,
                target_fps,
            )
        {
            return Ok(VideoTrackRemuxOutcome::Fallback(
                "source video frame rate does not match target fps",
            ));
        }
        if let Some(duration) = source.duration_secs
            && (clip.source_start_secs >= duration
                || clip.source_end_secs > duration + MAX_SOURCE_OVERRUN_SECS)
        {
            return Ok(VideoTrackRemuxOutcome::Fallback(
                "clip extends past source video duration",
            ));
        }
    }

    let first_time_base = sources[0].time_base;
    let first_avg_frame_rate = sources[0].avg_frame_rate;
    let first_codec_id = sources[0].key.codec_id;
    let first_codec_tag = sources[0].codec_tag;
    let same_time_base = sources
        .iter()
        .all(|source| source.time_base == first_time_base);
    let is_single_uncut = clips.len() == 1 && clips[0].source_start_secs <= 1e-6;
    let fine_time_base =
        i64::from(first_time_base.denominator()) >= i64::from(first_time_base.numerator()) * 1_000;
    let desired_time_base = if same_time_base && (is_single_uncut || fine_time_base) {
        first_time_base
    } else {
        ffmpeg::Rational::new(1, FALLBACK_TIMESCALE)
    };

    let mut octx = avformat::output_as(output_path, "mp4").map_err(|error| {
        VideoTrackRemuxError::Failed(format!(
            "Could not create {}: {error}",
            output_path.display()
        ))
    })?;
    {
        let first_stream = sources[0]
            .input
            .input()
            .stream(sources[0].stream_index)
            .ok_or_else(|| VideoTrackRemuxError::Failed("Source stream missing".into()))?;
        let mut out_stream = octx.add_stream(None).map_err(|error| {
            VideoTrackRemuxError::Failed(format!("Could not add output video stream: {error}"))
        })?;
        out_stream.set_parameters(first_stream.parameters());
        unsafe {
            let raw_stream = out_stream.as_mut_ptr();
            (*(*raw_stream).codecpar).codec_tag =
                normalized_output_codec_tag(first_codec_id, first_codec_tag);
            (*raw_stream).time_base = desired_time_base.into();
            if first_avg_frame_rate.numerator() > 0 && first_avg_frame_rate.denominator() > 0 {
                (*raw_stream).avg_frame_rate = first_avg_frame_rate.into();
            }
        }
    }

    let mut options = ffmpeg::Dictionary::new();
    // Preserve container color tags alongside faststart so NLEs read both the
    // track index and color space straight from the opening moov atom.
    options.set("movflags", "+faststart+write_colr");
    let header_result = octx.write_header_with(options).map(|_| ());
    if let Err(error) = header_result {
        drop(octx);
        let _ = std::fs::remove_file(output_path);
        return Err(VideoTrackRemuxError::Failed(format!(
            "Could not write MP4 header: {error}"
        )));
    }

    let out_tb = octx
        .stream(0)
        .ok_or_else(|| VideoTrackRemuxError::Failed("Output video stream missing".into()))?
        .time_base();

    let mut remux_output = RemuxOutput {
        path_to_index: &path_to_index,
        sources: &mut sources,
        octx: &mut octx,
        out_tb,
        avg_frame_rate: first_avg_frame_rate,
        cancel,
    };
    let result = remux_clips_into_output(clips, &mut remux_output, &mut on_progress);

    match result {
        Ok(VideoTrackRemuxOutcome::Copied(stats)) => {
            if cancel.load(Ordering::Relaxed) {
                drop(octx);
                let _ = std::fs::remove_file(output_path);
                return Err(VideoTrackRemuxError::Cancelled);
            }
            if let Err(error) = octx.write_trailer() {
                drop(octx);
                let _ = std::fs::remove_file(output_path);
                return Err(VideoTrackRemuxError::Failed(format!(
                    "Could not finish MP4 track: {error}"
                )));
            }
            drop(octx);
            if let Some(last) = clips.last() {
                on_progress(last.output_end_secs);
            }
            Ok(VideoTrackRemuxOutcome::Copied(stats))
        }
        Ok(VideoTrackRemuxOutcome::Fallback(reason)) => {
            drop(octx);
            let _ = std::fs::remove_file(output_path);
            Ok(VideoTrackRemuxOutcome::Fallback(reason))
        }
        Err(error) => {
            drop(octx);
            let _ = std::fs::remove_file(output_path);
            Err(error)
        }
    }
}

fn remux_clips_into_output(
    clips: &[VideoRemuxClip],
    output: &mut RemuxOutput<'_>,
    on_progress: &mut impl FnMut(f64),
) -> Result<VideoTrackRemuxOutcome, VideoTrackRemuxError> {
    let mut reordering = ReorderingState {
        saw_reordering: output.sources.iter().any(|source| source.video_delay > 0),
        used_non_bframe_assumption: false,
    };
    let out_tb = output.out_tb;
    let avg_frame_rate = output.avg_frame_rate;
    let cancel = output.cancel;
    let mut last_written_dts: Option<i64> = None;
    let mut last_dts_step: Option<i64> = None;
    let mut pending_packet: Option<PendingOutPacket> = None;
    let mut packets_written: u64 = 0;

    let total_output_end_ticks = secs_to_ticks(clips[clips.len() - 1].output_end_secs, out_tb);
    let approx_frame_ticks = if avg_frame_rate.numerator() > 0 && avg_frame_rate.denominator() > 0 {
        rescale_ts(1, avg_frame_rate.invert(), out_tb).max(1)
    } else {
        1
    };

    for clip in clips {
        if cancel.load(Ordering::Relaxed) {
            return Err(VideoTrackRemuxError::Cancelled);
        }
        let source = &mut output.sources[output.path_to_index[&clip.source]];
        let in_tb = source.time_base;
        let stream_index = source.stream_index;

        if clip.source_start_secs <= 1e-6 {
            if let Err(reason) = source.rewind_to_start() {
                return Ok(VideoTrackRemuxOutcome::Fallback(reason));
            }
        } else {
            let seek_us =
                ((clip.source_start_secs * 1_000_000.0).round() as i64 - SEEK_MARGIN_US).max(0);
            if source.input.seek_us(seek_us).is_err() {
                return Ok(VideoTrackRemuxOutcome::Fallback(
                    "source seek failed for trimmed clip",
                ));
            }
        }
        source.at_start = false;

        let start_ctx = ClipStartContext {
            in_tb,
            out_tb,
            clip_out_start_ticks: secs_to_ticks(clip.output_start_secs, out_tb),
            src_start_out_ticks: secs_to_ticks(clip.source_start_secs, out_tb),
        };
        let mut reader = VideoPacketReader::new(&mut source.input, stream_index, cancel);

        let start_packet =
            match find_clip_start_packet(&mut reader, clip, start_ctx, &mut reordering)? {
                ClipStartLookup::Found(found) => found,
                ClipStartLookup::Fallback(reason) => {
                    return Ok(VideoTrackRemuxOutcome::Fallback(reason));
                }
            };
        let mode = start_packet.mode;
        let min_allowed_src_pts = start_packet.pts;
        let clip_out_end_ticks = secs_to_ticks(clip.output_end_secs, out_tb);
        let mut max_clip_out_end_ticks: Option<i64> = None;
        let mut emitted_in_clip: u64 = 0;
        let mut next_item = Some((start_packet.packet, start_packet.pts, start_packet.dts));

        loop {
            let (packet, src_pts, src_dts) = match next_item.take() {
                Some(item) => item,
                None => match reader.next_packet() {
                    Ok(Some(packet)) => match extract_pts_dts(&packet, reordering.saw_reordering) {
                        Ok((pts, dts)) => (packet, pts, dts),
                        Err(reason) => return Ok(VideoTrackRemuxOutcome::Fallback(reason)),
                    },
                    Ok(None) => break,
                    Err(VideoTrackRemuxError::Cancelled) => {
                        return Err(VideoTrackRemuxError::Cancelled);
                    }
                    Err(_) => {
                        return Ok(VideoTrackRemuxOutcome::Fallback(
                            "source packet read failed",
                        ));
                    }
                },
            };

            if cancel.load(Ordering::Relaxed) {
                return Err(VideoTrackRemuxError::Cancelled);
            }

            if !reordering.saw_reordering && src_pts != src_dts {
                if reordering.used_non_bframe_assumption {
                    return Ok(VideoTrackRemuxOutcome::Fallback(
                        "unexpected B-frame reordering after non-B-frame cut",
                    ));
                }
                reordering.saw_reordering = true;
            }

            if src_pts < min_allowed_src_pts {
                return Ok(VideoTrackRemuxOutcome::Fallback(
                    "open-GOP leading frame precedes clip start keyframe",
                ));
            }

            let src_pts_secs = ticks_to_secs(src_pts, in_tb);
            let is_first_in_clip = emitted_in_clip == 0;

            if src_pts_secs >= clip.source_end_secs - END_EPS_SECS {
                if is_first_in_clip {
                    return Ok(VideoTrackRemuxOutcome::Fallback(
                        "clip ends before first video frame",
                    ));
                }
                if !reordering.saw_reordering {
                    if !packet.is_key() {
                        reordering.used_non_bframe_assumption = true;
                    }
                    break;
                }
                if !packet.is_key() {
                    return Ok(VideoTrackRemuxOutcome::Fallback(
                        "B-frame clip end is not aligned to a keyframe",
                    ));
                }
                match verify_closed_gop_end(
                    &mut reader,
                    in_tb,
                    src_pts,
                    clip.source_end_secs,
                    reordering.saw_reordering,
                )? {
                    Ok(()) => break,
                    Err(reason) => return Ok(VideoTrackRemuxOutcome::Fallback(reason)),
                }
            }

            let r_pts = rescale_ts(src_pts, in_tb, out_tb);
            let r_dts = rescale_ts(src_dts, in_tb, out_tb);
            let r_dur = if packet.duration() > 0 {
                rescale_ts(packet.duration(), in_tb, out_tb).max(1)
            } else {
                0
            };

            let (out_pts, out_dts) = match mode {
                ClipTimestampMode::UniformShift(shift) => (r_pts + shift, r_dts + shift),
                ClipTimestampMode::NonBFrameClampedFirst {
                    first_pts_ticks,
                    shift,
                } => {
                    if is_first_in_clip {
                        (first_pts_ticks, first_pts_ticks)
                    } else {
                        (r_pts + shift, r_dts + shift)
                    }
                }
            };

            if out_pts < out_dts {
                return Ok(VideoTrackRemuxOutcome::Fallback(
                    "output packet has PTS < DTS",
                ));
            }
            if let Some(prev_dts) = last_written_dts
                && out_dts <= prev_dts
            {
                return Ok(VideoTrackRemuxOutcome::Fallback(
                    "non-monotonic output DTS across clip boundary",
                ));
            }

            let step = last_written_dts.map(|prev| out_dts - prev);
            if let Some(step) = step
                && step > 0
            {
                last_dts_step = Some(step);
            }
            last_written_dts = Some(out_dts);

            if let Some(mut previous) = pending_packet.take() {
                if !reordering.saw_reordering || previous.out_duration <= 0 {
                    previous.out_duration = (out_dts - previous.out_dts).max(1);
                }
                write_out_packet(output.octx, previous)?;
                packets_written += 1;
            }

            let effective_dur = if r_dur > 0 {
                r_dur
            } else {
                last_dts_step.unwrap_or(approx_frame_ticks).max(1)
            };
            let pkt_end = out_pts.saturating_add(effective_dur);
            max_clip_out_end_ticks =
                Some(max_clip_out_end_ticks.map_or(pkt_end, |prev| prev.max(pkt_end)));

            pending_packet = Some(PendingOutPacket {
                packet,
                out_pts,
                out_dts,
                out_duration: r_dur,
            });
            emitted_in_clip += 1;

            if packets_written % PROGRESS_PACKET_STRIDE == 0 {
                on_progress(ticks_to_secs(out_pts, out_tb).max(0.0));
            }
        }

        if emitted_in_clip == 0 {
            return Ok(VideoTrackRemuxOutcome::Fallback(
                "clip produced no video packets",
            ));
        }

        if reordering.saw_reordering {
            let tolerance = approx_frame_ticks.max(secs_to_ticks(ALIGN_EPS_SECS, out_tb));
            if let Some(max_end) = max_clip_out_end_ticks
                && clip_out_end_ticks.saturating_sub(max_end) > tolerance
            {
                return Ok(VideoTrackRemuxOutcome::Fallback(
                    "reordered video source ended before clip end",
                ));
            }
        }
    }

    let Some(mut last) = pending_packet.take() else {
        return Ok(VideoTrackRemuxOutcome::Fallback(
            "track produced no video packets",
        ));
    };

    if !reordering.saw_reordering {
        let remaining = total_output_end_ticks - last.out_pts;
        if remaining > 0 {
            last.out_duration = remaining;
        } else if last.out_duration <= 0 {
            last.out_duration = last_dts_step.unwrap_or(approx_frame_ticks).max(1);
        }
    } else if last.out_duration <= 0 {
        last.out_duration = last_dts_step.unwrap_or(approx_frame_ticks).max(1);
    }

    write_out_packet(output.octx, last)?;
    packets_written += 1;

    Ok(VideoTrackRemuxOutcome::Copied(VideoTrackRemuxStats {
        packets_written,
        clips_copied: clips.len(),
    }))
}

fn find_clip_start_packet(
    reader: &mut VideoPacketReader<'_>,
    clip: &VideoRemuxClip,
    ctx: ClipStartContext,
    reordering: &mut ReorderingState,
) -> Result<ClipStartLookup, VideoTrackRemuxError> {
    let in_tb = ctx.in_tb;
    let out_tb = ctx.out_tb;
    let clip_out_start_ticks = ctx.clip_out_start_ticks;
    let src_start_out_ticks = ctx.src_start_out_ticks;

    if clip.source_start_secs <= 1e-6 {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return Ok(ClipStartLookup::Fallback("source has no video packets")),
            Err(VideoTrackRemuxError::Cancelled) => return Err(VideoTrackRemuxError::Cancelled),
            Err(_) => return Ok(ClipStartLookup::Fallback("source packet read failed")),
        };
        if !packet.is_key() {
            return Ok(ClipStartLookup::Fallback(
                "source video does not begin with a keyframe",
            ));
        }
        let (pts, dts) = match extract_pts_dts(&packet, reordering.saw_reordering) {
            Ok(ts) => ts,
            Err(reason) => return Ok(ClipStartLookup::Fallback(reason)),
        };
        if !reordering.saw_reordering && pts != dts {
            if reordering.used_non_bframe_assumption {
                return Ok(ClipStartLookup::Fallback("unexpected B-frame reordering"));
            }
            reordering.saw_reordering = true;
        }
        let pts_secs = ticks_to_secs(pts, in_tb);
        if !(-ALIGN_EPS_SECS..=FIRST_FRAME_SLACK_SECS).contains(&pts_secs) {
            return Ok(ClipStartLookup::Fallback(
                "unexpected initial video packet timestamp",
            ));
        }
        let shift = if pts_secs < 0.0 {
            clip_out_start_ticks - rescale_ts(pts, in_tb, out_tb)
        } else {
            clip_out_start_ticks
        };
        return Ok(ClipStartLookup::Found(ClipStartPacket {
            packet,
            pts,
            dts,
            mode: ClipTimestampMode::UniformShift(shift),
        }));
    }

    if reordering.saw_reordering {
        return find_reordered_clip_start_packet(reader, clip, in_tb, out_tb, clip_out_start_ticks);
    }

    let mut candidate: Option<(ffmpeg::Packet, i64, i64)> = None;
    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => {
                return match candidate {
                    Some((cand, pts, dts)) if cand.is_key() => {
                        let pts_secs = ticks_to_secs(pts, in_tb);
                        let mode = if (pts_secs - clip.source_start_secs).abs() <= ALIGN_EPS_SECS {
                            ClipTimestampMode::UniformShift(
                                clip_out_start_ticks - rescale_ts(pts, in_tb, out_tb),
                            )
                        } else {
                            reordering.used_non_bframe_assumption = true;
                            ClipTimestampMode::NonBFrameClampedFirst {
                                first_pts_ticks: clip_out_start_ticks,
                                shift: clip_out_start_ticks - src_start_out_ticks,
                            }
                        };
                        Ok(ClipStartLookup::Found(ClipStartPacket {
                            packet: cand,
                            pts,
                            dts,
                            mode,
                        }))
                    }
                    _ => Ok(ClipStartLookup::Fallback(
                        "no keyframe covering trimmed clip start",
                    )),
                };
            }
            Err(VideoTrackRemuxError::Cancelled) => return Err(VideoTrackRemuxError::Cancelled),
            Err(_) => return Ok(ClipStartLookup::Fallback("source packet read failed")),
        };

        let (pts, dts) = match extract_pts_dts(&packet, false) {
            Ok(ts) => ts,
            Err(reason) => return Ok(ClipStartLookup::Fallback(reason)),
        };
        let pts_secs = ticks_to_secs(pts, in_tb);

        if pts != dts {
            if reordering.used_non_bframe_assumption {
                return Ok(ClipStartLookup::Fallback("unexpected B-frame reordering"));
            }
            reordering.saw_reordering = true;
            reader.push_front(packet);
            if let Some((cand, _, _)) = candidate.take() {
                reader.push_front(cand);
            }
            return find_reordered_clip_start_packet(
                reader,
                clip,
                in_tb,
                out_tb,
                clip_out_start_ticks,
            );
        }

        if pts_secs <= clip.source_start_secs
            || (packet.is_key() && (pts_secs - clip.source_start_secs).abs() <= ALIGN_EPS_SECS)
        {
            candidate = Some((packet, pts, dts));
            continue;
        }

        reader.push_front(packet);
        return match candidate {
            Some((cand, cand_pts, cand_dts)) if cand.is_key() => {
                let cand_secs = ticks_to_secs(cand_pts, in_tb);
                let mode = if (cand_secs - clip.source_start_secs).abs() <= ALIGN_EPS_SECS {
                    ClipTimestampMode::UniformShift(
                        clip_out_start_ticks - rescale_ts(cand_pts, in_tb, out_tb),
                    )
                } else {
                    reordering.used_non_bframe_assumption = true;
                    ClipTimestampMode::NonBFrameClampedFirst {
                        first_pts_ticks: clip_out_start_ticks,
                        shift: clip_out_start_ticks - src_start_out_ticks,
                    }
                };
                Ok(ClipStartLookup::Found(ClipStartPacket {
                    packet: cand,
                    pts: cand_pts,
                    dts: cand_dts,
                    mode,
                }))
            }
            Some(_) => Ok(ClipStartLookup::Fallback("trimmed clip start is mid-GOP")),
            None => Ok(ClipStartLookup::Fallback(
                "seek landed past trimmed clip start",
            )),
        };
    }
}

fn find_reordered_clip_start_packet(
    reader: &mut VideoPacketReader<'_>,
    clip: &VideoRemuxClip,
    in_tb: ffmpeg::Rational,
    out_tb: ffmpeg::Rational,
    clip_out_start_ticks: i64,
) -> Result<ClipStartLookup, VideoTrackRemuxError> {
    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return Ok(ClipStartLookup::Fallback("clip start keyframe not found")),
            Err(VideoTrackRemuxError::Cancelled) => return Err(VideoTrackRemuxError::Cancelled),
            Err(_) => return Ok(ClipStartLookup::Fallback("source packet read failed")),
        };
        let (pts, dts) = match extract_pts_dts(&packet, true) {
            Ok(ts) => ts,
            Err(reason) => return Ok(ClipStartLookup::Fallback(reason)),
        };
        let pts_secs = ticks_to_secs(pts, in_tb);
        let dts_secs = ticks_to_secs(dts, in_tb);
        if packet.is_key() && (pts_secs - clip.source_start_secs).abs() <= ALIGN_EPS_SECS {
            let shift = clip_out_start_ticks - rescale_ts(pts, in_tb, out_tb);
            return Ok(ClipStartLookup::Found(ClipStartPacket {
                packet,
                pts,
                dts,
                mode: ClipTimestampMode::UniformShift(shift),
            }));
        }
        if dts_secs > clip.source_start_secs + ALIGN_EPS_SECS {
            return Ok(ClipStartLookup::Fallback(
                "B-frame clip start is not aligned to a keyframe",
            ));
        }
    }
}

fn verify_closed_gop_end(
    reader: &mut VideoPacketReader<'_>,
    in_tb: ffmpeg::Rational,
    boundary_keyframe_pts: i64,
    clip_source_end_secs: f64,
    saw_reordering: bool,
) -> Result<Result<(), &'static str>, VideoTrackRemuxError> {
    for index in 0..MAX_REORDER_PACKETS {
        let Some(peeked) = (match reader.peek(index) {
            Ok(peeked) => peeked,
            Err(VideoTrackRemuxError::Cancelled) => return Err(VideoTrackRemuxError::Cancelled),
            Err(_) => return Ok(Err("unreadable packet at B-frame clip end")),
        }) else {
            break;
        };
        let (pts, _) = match extract_pts_dts(peeked, saw_reordering) {
            Ok(ts) => ts,
            Err(reason) => return Ok(Err(reason)),
        };
        if pts < boundary_keyframe_pts
            || ticks_to_secs(pts, in_tb) < clip_source_end_secs - END_EPS_SECS
        {
            return Ok(Err("B-frame clip end crosses GOP dependencies"));
        }
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        h264::H264Encoder,
        mp4::MP4File,
        segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig},
    };
    use cap_media_info::VideoInfo;
    use std::time::Duration;

    fn encode_mp4(path: &Path, width: u32, height: u32, fps: u32, timestamps: &[Duration]) {
        ffmpeg::init().unwrap();
        let input = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::NV12, width, height, fps);
        let mut mp4 = MP4File::init(
            "test",
            path.to_path_buf(),
            false,
            |output| H264Encoder::builder(input).build(output),
            |_| None,
        )
        .unwrap();
        for (index, &timestamp) in timestamps.iter().enumerate() {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width, height);
            frame.data_mut(0).fill(32 + ((index * 7) % 180) as u8);
            frame.data_mut(1).fill(128);
            mp4.queue_video_frame(frame, timestamp).unwrap();
        }
        mp4.finish().unwrap().video_finish.unwrap();
    }

    struct TestPacket {
        pts: Option<i64>,
        dts: Option<i64>,
        data: Vec<u8>,
    }

    fn read_video_packets(path: &Path) -> (ffmpeg::Rational, Vec<TestPacket>) {
        let mut input = ffmpeg::format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
        let index = stream.index();
        let time_base = stream.time_base();
        let mut packets = Vec::new();
        for (stream, packet) in input.packets() {
            if stream.index() == index {
                packets.push(TestPacket {
                    pts: packet.pts(),
                    dts: packet.dts(),
                    data: packet.data().unwrap().to_vec(),
                });
            }
        }
        (time_base, packets)
    }

    fn decoded_frame_hashes(path: &Path) -> Vec<u64> {
        let mut input = ffmpeg::format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
        let index = stream.index();
        let mut decoder = ffmpeg::codec::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .video()
            .unwrap();
        let mut frame = ffmpeg::frame::Video::empty();
        let mut hashes = Vec::new();
        let hash_frame = |frame: &ffmpeg::frame::Video| -> u64 {
            assert!(!frame.is_corrupt());
            let mut h = 0xcbf2_9ce4_8422_2325_u64;
            for plane in 0..frame.planes() {
                let width = frame.plane_width(plane) as usize;
                let height = frame.plane_height(plane) as usize;
                let stride = frame.stride(plane);
                for row in frame.data(plane).chunks(stride).take(height) {
                    for &byte in &row[..width] {
                        h ^= u64::from(byte);
                        h = h.wrapping_mul(0x0100_0000_01b3);
                    }
                }
            }
            h
        };
        for (stream, packet) in input.packets() {
            if stream.index() != index {
                continue;
            }
            decoder.send_packet(&packet).unwrap();
            loop {
                match decoder.receive_frame(&mut frame) {
                    Ok(()) => hashes.push(hash_frame(&frame)),
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                    Err(error) => panic!("Decode error: {error}"),
                }
            }
        }
        decoder.send_eof().unwrap();
        loop {
            match decoder.receive_frame(&mut frame) {
                Ok(()) => hashes.push(hash_frame(&frame)),
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => panic!("Drain error: {error}"),
            }
        }
        hashes
    }

    fn mp4_box_order(path: &Path) -> Vec<[u8; 4]> {
        let bytes = std::fs::read(path).unwrap();
        let mut offset = 0usize;
        let mut boxes = Vec::new();
        while offset + 8 <= bytes.len() {
            let size = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as u64;
            let kind: [u8; 4] = bytes[offset + 4..offset + 8].try_into().unwrap();
            let actual_size = if size == 1 {
                u64::from_be_bytes(bytes[offset + 8..offset + 16].try_into().unwrap()) as usize
            } else if size == 0 {
                bytes.len() - offset
            } else {
                size as usize
            };
            assert!(actual_size >= 8 && offset + actual_size <= bytes.len());
            boxes.push(kind);
            offset += actual_size;
        }
        boxes
    }

    #[test]
    fn uncut_single_clip_preserves_packets_decoded_frames_and_faststart() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.mp4");
        let output = dir.path().join("output.mp4");
        let timestamps: Vec<Duration> = (0..60)
            .map(|i| Duration::from_nanos(i * 1_000_000_000 / 30))
            .collect();
        encode_mp4(&source, 160, 120, 30, &timestamps);

        let cancel = AtomicBool::new(false);
        let mut last_progress = 0.0_f64;
        let outcome = remux_video_track_clips(
            &[VideoRemuxClip {
                source: source.clone(),
                source_start_secs: 0.0,
                source_end_secs: 2.0,
                output_start_secs: 0.0,
                output_end_secs: 2.0,
                source_nominal_fps: Some(30),
            }],
            &output,
            Some(30),
            &cancel,
            |secs| {
                assert!(secs >= last_progress - 1e-6);
                last_progress = secs;
            },
        )
        .unwrap();

        assert_eq!(
            outcome,
            VideoTrackRemuxOutcome::Copied(VideoTrackRemuxStats {
                packets_written: 60,
                clips_copied: 1,
            })
        );
        assert!((last_progress - 2.0).abs() < 1e-6);

        let (src_tb, src_pkts) = read_video_packets(&source);
        let (out_tb, out_pkts) = read_video_packets(&output);
        assert_eq!(src_tb, out_tb);
        assert_eq!(src_pkts.len(), out_pkts.len());
        for (src, out) in src_pkts.iter().zip(out_pkts.iter()) {
            assert_eq!(src.pts, out.pts);
            assert_eq!(src.dts, out.dts);
            assert_eq!(src.data, out.data);
        }
        assert_eq!(decoded_frame_hashes(&source), decoded_frame_hashes(&output));

        let boxes = mp4_box_order(&output);
        let moov = boxes.iter().position(|kind| kind == b"moov").unwrap();
        let mdat = boxes.iter().position(|kind| kind == b"mdat").unwrap();
        assert!(moov < mdat, "expected moov before mdat, got {boxes:?}");
    }

    #[test]
    fn fragmented_directory_remuxes_losslessly_with_exact_duration() {
        let dir = tempfile::tempdir().unwrap();
        let frag_dir = dir.path().join("display");
        let output = dir.path().join("output.mp4");

        ffmpeg::init().unwrap();
        let mut encoder = SegmentedVideoEncoder::init(
            frag_dir.clone(),
            VideoInfo {
                pixel_format: cap_media_info::Pixel::NV12,
                width: 160,
                height: 120,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(30, 1),
            },
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        for index in 0..90u64 {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 160, 120);
            frame.data_mut(0).fill(40 + (index % 150) as u8);
            frame.data_mut(1).fill(128);
            encoder
                .queue_frame(frame, Duration::from_micros(index * 1_000_000 / 30))
                .unwrap();
        }
        encoder.finish().unwrap();

        let cancel = AtomicBool::new(false);
        let outcome = remux_video_track_clips(
            &[VideoRemuxClip {
                source: frag_dir,
                source_start_secs: 0.0,
                source_end_secs: 3.0,
                output_start_secs: 0.0,
                output_end_secs: 3.0,
                source_nominal_fps: Some(30),
            }],
            &output,
            Some(30),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            outcome,
            VideoTrackRemuxOutcome::Copied(VideoTrackRemuxStats {
                packets_written: 90,
                clips_copied: 1,
            })
        );
        assert_eq!(decoded_frame_hashes(&output).len(), 90);
        let duration = crate::remux::get_media_duration(&output)
            .unwrap()
            .as_secs_f64();
        assert!((duration - 3.0).abs() < 0.05, "duration={duration}");
    }

    #[test]
    fn vfr_keyframe_hold_start_cut_preserves_sync() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("vfr.mp4");
        let output = dir.path().join("trimmed.mp4");
        let timestamps = [
            Duration::from_millis(0),
            Duration::from_millis(2_000),
            Duration::from_millis(2_500),
        ];
        encode_mp4(&source, 160, 120, 30, &timestamps);

        let cancel = AtomicBool::new(false);
        let outcome = remux_video_track_clips(
            &[VideoRemuxClip {
                source: source.clone(),
                source_start_secs: 1.0,
                source_end_secs: 3.0,
                output_start_secs: 0.0,
                output_end_secs: 2.0,
                source_nominal_fps: Some(30),
            }],
            &output,
            Some(30),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            outcome,
            VideoTrackRemuxOutcome::Copied(VideoTrackRemuxStats {
                packets_written: 3,
                clips_copied: 1,
            })
        );

        let (tb, packets) = read_video_packets(&output);
        let pts_secs: Vec<f64> = packets
            .iter()
            .map(|packet| ticks_to_secs(packet.pts.unwrap(), tb))
            .collect();
        assert!((pts_secs[0] - 0.0).abs() < 1e-3, "{pts_secs:?}");
        assert!((pts_secs[1] - 1.0).abs() < 1e-3, "{pts_secs:?}");
        assert!((pts_secs[2] - 1.5).abs() < 1e-3, "{pts_secs:?}");
        let duration = crate::remux::get_media_duration(&output)
            .unwrap()
            .as_secs_f64();
        assert!((duration - 2.0).abs() < 0.02, "duration={duration}");
        assert_eq!(decoded_frame_hashes(&source), decoded_frame_hashes(&output));
    }

    #[test]
    fn mismatched_segment_dimensions_falls_back_without_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let seg0 = dir.path().join("seg0.mp4");
        let seg1 = dir.path().join("seg1.mp4");
        let output = dir.path().join("out.mp4");
        let timestamps: Vec<Duration> = (0..15)
            .map(|i| Duration::from_nanos(i * 1_000_000_000 / 30))
            .collect();
        encode_mp4(&seg0, 160, 120, 30, &timestamps);
        encode_mp4(&seg1, 320, 240, 30, &timestamps);

        let cancel = AtomicBool::new(false);
        let outcome = remux_video_track_clips(
            &[
                VideoRemuxClip {
                    source: seg0,
                    source_start_secs: 0.0,
                    source_end_secs: 0.5,
                    output_start_secs: 0.0,
                    output_end_secs: 0.5,
                    source_nominal_fps: Some(30),
                },
                VideoRemuxClip {
                    source: seg1,
                    source_start_secs: 0.0,
                    source_end_secs: 0.5,
                    output_start_secs: 0.5,
                    output_end_secs: 1.0,
                    source_nominal_fps: Some(30),
                },
            ],
            &output,
            Some(30),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert!(matches!(outcome, VideoTrackRemuxOutcome::Fallback(_)));
        assert!(!output.exists());
    }

    #[test]
    fn cancellation_returns_cancelled_and_leaves_no_output() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.mp4");
        let output = dir.path().join("cancelled.mp4");
        let timestamps: Vec<Duration> = (0..15)
            .map(|i| Duration::from_nanos(i * 1_000_000_000 / 30))
            .collect();
        encode_mp4(&source, 160, 120, 30, &timestamps);

        let cancel = AtomicBool::new(true);
        let result = remux_video_track_clips(
            &[VideoRemuxClip {
                source,
                source_start_secs: 0.0,
                source_end_secs: 0.5,
                output_start_secs: 0.0,
                output_end_secs: 0.5,
                source_nominal_fps: Some(30),
            }],
            &output,
            Some(30),
            &cancel,
            |_| {},
        );
        assert_eq!(result, Err(VideoTrackRemuxError::Cancelled));
        assert!(!output.exists());
    }

    #[test]
    fn short_reordered_source_falls_back_instead_of_ending_early() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("bframe_short.mp4");
        let output = dir.path().join("out.mp4");

        let codec = ffmpeg::encoder::find_by_name("libx264")
            .or_else(|| ffmpeg::encoder::find(ffmpeg::codec::Id::H264))
            .unwrap();
        let mut octx = avformat::output(&source).unwrap();
        let mut encoder = ffmpeg::codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()
            .unwrap();
        encoder.set_width(160);
        encoder.set_height(120);
        encoder.set_format(ffmpeg::format::Pixel::YUV420P);
        encoder.set_time_base((1, 30));
        encoder.set_frame_rate(Some((30, 1)));
        encoder.set_max_b_frames(2);
        encoder.set_gop(30);
        let mut opts = ffmpeg::Dictionary::new();
        opts.set("preset", "ultrafast");
        let mut encoder = encoder.open_with(opts).unwrap();
        let mut stream = octx.add_stream(codec).unwrap();
        stream.set_parameters(&encoder);
        stream.set_time_base((1, 30));
        octx.write_header().unwrap();
        let out_tb = octx.stream(0).unwrap().time_base();

        for i in 0..84i64 {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUV420P, 160, 120);
            frame.data_mut(0).fill(32 + ((i * 5) % 180) as u8);
            frame.data_mut(1).fill(128);
            frame.data_mut(2).fill(128);
            frame.set_pts(Some(i));
            encoder.send_frame(&frame).unwrap();
            let mut pkt = ffmpeg::Packet::empty();
            while encoder.receive_packet(&mut pkt).is_ok() {
                pkt.set_stream(0);
                pkt.rescale_ts((1, 30), out_tb);
                pkt.write_interleaved(&mut octx).unwrap();
            }
        }
        encoder.send_eof().unwrap();
        let mut pkt = ffmpeg::Packet::empty();
        while encoder.receive_packet(&mut pkt).is_ok() {
            pkt.set_stream(0);
            pkt.rescale_ts((1, 30), out_tb);
            pkt.write_interleaved(&mut octx).unwrap();
        }
        octx.write_trailer().unwrap();
        drop(octx);

        let cancel = AtomicBool::new(false);
        let short_outcome = remux_video_track_clips(
            &[VideoRemuxClip {
                source: source.clone(),
                source_start_secs: 0.0,
                source_end_secs: 3.0,
                output_start_secs: 0.0,
                output_end_secs: 3.0,
                source_nominal_fps: Some(30),
            }],
            &output,
            Some(30),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            short_outcome,
            VideoTrackRemuxOutcome::Fallback("reordered video source ended before clip end")
        );
        assert!(!output.exists());

        let exact_outcome = remux_video_track_clips(
            &[VideoRemuxClip {
                source,
                source_start_secs: 0.0,
                source_end_secs: 2.8,
                output_start_secs: 0.0,
                output_end_secs: 2.8,
                source_nominal_fps: Some(30),
            }],
            &output,
            Some(30),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert!(matches!(exact_outcome, VideoTrackRemuxOutcome::Copied(_)));
        assert!(output.exists());
    }

    #[test]
    fn source_fps_matching_handles_cfr_vfr_fractional_and_mismatch() {
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(30, 1),
            Some(30),
            30
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(30, 1),
            Some(30),
            60
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(60, 1),
            Some(60),
            30
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(30_000, 1001),
            None,
            30
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(60_000, 1001),
            Some(59),
            60
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(24_000, 1001),
            None,
            24
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(2520, 83),
            Some(30),
            30
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(24, 1),
            Some(24),
            25
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(59, 1),
            None,
            60
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(11, 1),
            Some(60),
            60
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(30, 1),
            Some(60),
            30
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(6015, 100),
            Some(60),
            60
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(60, 1),
            Some(30),
            30
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(60, 1),
            Some(30),
            60
        ));
        assert!(source_fps_matches_target(
            ffmpeg::Rational::new(0, 1),
            Some(30),
            30
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(0, 1),
            None,
            30
        ));
        assert!(!source_fps_matches_target(
            ffmpeg::Rational::new(30, 1),
            Some(30),
            0
        ));
    }

    #[test]
    fn fps_mismatch_falls_back_without_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.mp4");
        let output = dir.path().join("out.mp4");
        let timestamps: Vec<Duration> = (0..30)
            .map(|i| Duration::from_nanos(i * 1_000_000_000 / 30))
            .collect();
        encode_mp4(&source, 160, 120, 30, &timestamps);

        let cancel = AtomicBool::new(false);
        let outcome = remux_video_track_clips(
            &[VideoRemuxClip {
                source,
                source_start_secs: 0.0,
                source_end_secs: 1.0,
                output_start_secs: 0.0,
                output_end_secs: 1.0,
                source_nominal_fps: Some(30),
            }],
            &output,
            Some(60),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            outcome,
            VideoTrackRemuxOutcome::Fallback("source video frame rate does not match target fps")
        );
        assert!(!output.exists());
    }
}
