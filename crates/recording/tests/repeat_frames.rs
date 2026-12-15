use cap_enc_ffmpeg::{
    remux::{concatenate_m4s_segments_with_init, get_media_duration, probe_video_can_decode},
    segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig},
};
use cap_media_info::{RawVideoFormat, VideoInfo};
use cap_recording::{
    ChannelVideoSource, ChannelVideoSourceConfig, OutputPipeline,
    ffmpeg::{FFmpegVideoFrame, SegmentedVideoMuxer, SegmentedVideoMuxerConfig},
};
use cap_timestamp::{Timestamp, Timestamps};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const FPS: u64 = 30;
const FRAMES: u64 = 90;
const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;

fn script_luma(frame: u64) -> u8 {
    match frame {
        0..10 => {
            if frame % 2 == 0 {
                40
            } else {
                200
            }
        }
        10..40 => 110,
        40..55 => [30, 80, 130, 180, 230][((frame - 40) / 3) as usize],
        55..65 => {
            if frame % 2 == 0 {
                60
            } else {
                180
            }
        }
        _ => 210,
    }
}

fn bgra_frame(luma: u8) -> ffmpeg::frame::Video {
    let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, WIDTH, HEIGHT);
    let stride = frame.stride(0);
    let data = frame.data_mut(0);
    for y in 0..HEIGHT as usize {
        let row = &mut data[y * stride..y * stride + WIDTH as usize * 4];
        for pixel in row.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[luma, luma, luma, 255]);
        }
    }
    frame
}

fn video_info() -> VideoInfo {
    VideoInfo::from_raw(RawVideoFormat::Bgra, WIDTH, HEIGHT, FPS as u32)
}

fn concat_segments(base: &Path, out: &Path) -> Vec<PathBuf> {
    let mut segments: Vec<PathBuf> = std::fs::read_dir(base)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "m4s"))
        .collect();
    segments.sort();
    assert!(
        !segments.is_empty(),
        "no fragments under {}",
        base.display()
    );

    let mut combined = std::fs::read(base.join("init.mp4")).unwrap();
    for segment in &segments {
        combined.extend(std::fs::read(segment).unwrap());
    }
    let fmp4 = out.with_extension("fmp4.mp4");
    std::fs::write(&fmp4, combined).unwrap();
    concatenate_m4s_segments_with_init(&base.join("init.mp4"), &segments, out).unwrap();
    segments
}

fn read_packet_pts_and_durations(path: &Path) -> Vec<(f64, f64)> {
    let mut input = ffmpeg::format::input(path).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    let tb = f64::from(stream.time_base());
    let mut packets: Vec<(f64, f64)> = input
        .packets()
        .filter(|(stream, _)| stream.index() == index)
        .map(|(_, packet)| {
            (
                packet.pts().unwrap_or(0) as f64 * tb,
                packet.duration() as f64 * tb,
            )
        })
        .collect();
    packets.sort_by(|a, b| a.partial_cmp(b).unwrap());
    packets
}

fn decode_luma_frames(path: &Path) -> Vec<(f64, f64)> {
    let mut input = ffmpeg::format::input(path).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    let tb = f64::from(stream.time_base());
    let context = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).unwrap();
    let mut decoder = context.decoder().video().unwrap();
    let mut frames = Vec::new();
    let mut frame = ffmpeg::frame::Video::empty();
    let record = |frame: &ffmpeg::frame::Video, frames: &mut Vec<(f64, f64)>| {
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let stride = frame.stride(0);
        let data = frame.data(0);
        let mut sum = 0u64;
        for row in 0..height {
            for &byte in &data[row * stride..row * stride + width] {
                sum += u64::from(byte);
            }
        }
        let mean = sum as f64 / (width * height) as f64;
        let pts = frame.pts().unwrap_or(0) as f64 * tb;
        frames.push((pts, mean));
    };
    for (stream, packet) in input.packets() {
        if stream.index() != index {
            continue;
        }
        if decoder.send_packet(&packet).is_ok() {
            while decoder.receive_frame(&mut frame).is_ok() {
                record(&frame, &mut frames);
            }
        }
    }
    let _ = decoder.send_eof();
    while decoder.receive_frame(&mut frame).is_ok() {
        record(&frame, &mut frames);
    }
    frames.sort_by(|a, b| a.partial_cmp(b).unwrap());
    frames
}

fn expected_decoded_luma(input: u8) -> f64 {
    16.0 + (f64::from(input) / 255.0) * 219.0
}

fn frame_at(frames: &[(f64, f64)], seconds: f64) -> (f64, f64) {
    let first_pts = frames[0].0;
    let target = first_pts + seconds;
    let mut chosen = frames[0];
    for &(pts, luma) in frames {
        if pts <= target + 1e-6 {
            chosen = (pts, luma);
        } else {
            break;
        }
    }
    chosen
}

fn encode_dense_baseline(dir: &Path, out: &Path) {
    let mut encoder = SegmentedVideoEncoder::init(
        dir.to_path_buf(),
        video_info(),
        SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(1),
            ..Default::default()
        },
    )
    .unwrap();
    for frame in 0..FRAMES {
        let timestamp = Duration::from_micros(frame * 1_000_000 / FPS);
        encoder
            .queue_frame(bgra_frame(script_luma(frame)), timestamp)
            .unwrap();
    }
    encoder.finish().unwrap();
    concat_segments(dir, out);
}

#[tokio::test]
async fn idle_heavy_screen_recording_holds_repeats_without_losing_pixels_or_timing() {
    ffmpeg::init().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let display_dir = temp.path().join("display");
    let timestamps = Timestamps::now();
    let base = timestamps.instant();
    let (tx, rx) = flume::bounded::<FFmpegVideoFrame>(32);

    let emit = {
        let mut luma = Vec::new();
        for frame in 0..FRAMES {
            luma.push(script_luma(frame));
        }
        tokio::spawn(async move {
            for (frame, &value) in luma.iter().enumerate() {
                let due = base + Duration::from_micros(frame as u64 * 1_000_000 / FPS);
                tokio::time::sleep_until(due.into()).await;
                let sent = tx
                    .send_async(FFmpegVideoFrame {
                        inner: bgra_frame(value),
                        timestamp: Timestamp::Instant(due),
                    })
                    .await;
                if sent.is_err() {
                    break;
                }
            }
            tx
        })
    };

    let pipeline = OutputPipeline::builder(display_dir.clone())
        .with_video::<ChannelVideoSource<FFmpegVideoFrame>>(ChannelVideoSourceConfig::new(
            video_info(),
            rx,
        ))
        .with_timestamps(timestamps)
        .build::<SegmentedVideoMuxer>(SegmentedVideoMuxerConfig {
            timed_fragments: true,
            segment_duration: Duration::from_secs(2),
            skip_repeated_frames: true,
            max_frame_hold: Some(Duration::from_millis(400)),
            ..Default::default()
        })
        .await
        .unwrap();

    let sender = emit.await.unwrap();
    tokio::time::sleep(Duration::from_millis(180)).await;
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        drop(sender);
    });
    let finished = pipeline.stop().await.unwrap();
    release.await.unwrap();
    assert!(finished.video_frame_count >= FRAMES);

    let joined = temp.path().join("joined.mp4");
    concat_segments(&display_dir, &joined);
    assert!(probe_video_can_decode(&joined).unwrap());
    let duration = get_media_duration(&joined).unwrap();
    assert!(
        duration >= Duration::from_millis(3_000) && duration <= Duration::from_millis(3_450),
        "recording duration {duration:?} must cover the captured span through Stop"
    );

    let packets = read_packet_pts_and_durations(&joined);
    let unique_script_frames = 10 + 1 + 5 + 10 + 1;
    assert!(
        packets.len() >= unique_script_frames,
        "every visual change must be encoded: {} < {unique_script_frames}",
        packets.len()
    );
    assert!(
        packets.len() <= unique_script_frames + 8,
        "repeats must be held instead of encoded: {} packets for {FRAMES} captured frames (pts {:?})",
        packets.len(),
        packets.iter().map(|(pts, _)| *pts).collect::<Vec<_>>()
    );

    let reduced = decode_luma_frames(&joined);
    assert!(!reduced.is_empty());
    for &(pts, mean) in reduced.iter().skip(1) {
        let first = reduced[0].0;
        let script_frame = ((pts - first) * FPS as f64).round();
        let base_luma = script_luma(script_frame.clamp(0.0, (FRAMES - 1) as f64) as u64);
        let expected = expected_decoded_luma(base_luma);
        assert!(
            (mean - expected).abs() < 14.0,
            "frame at {:.3}s (script {script_frame}) mean luma {mean:.1} != expected {expected:.1}",
            pts - first
        );
    }

    let baseline_dir = temp.path().join("baseline");
    let baseline = temp.path().join("baseline.mp4");
    encode_dense_baseline(&baseline_dir, &baseline);
    let dense = decode_luma_frames(&baseline);
    assert_eq!(dense.len(), FRAMES as usize);
    let dense_duration = get_media_duration(&baseline).unwrap();
    assert!(dense_duration <= Duration::from_millis(3_100));

    for sample in [0.15, 0.6, 1.4, 1.75, 2.0, 2.8] {
        let (_, sparse_luma) = frame_at(&reduced, sample);
        let (_, dense_luma) = frame_at(&dense, sample);
        let script_frame = (sample * FPS as f64).floor() as u64;
        let expected = expected_decoded_luma(script_luma(script_frame));
        assert!(
            (sparse_luma - dense_luma).abs() < 8.0,
            "sample {sample}s: sparse {sparse_luma:.1} vs dense {dense_luma:.1}"
        );
        assert!(
            (sparse_luma - expected).abs() < 14.0,
            "sample {sample}s: sparse {sparse_luma:.1} vs script {expected:.1}"
        );
    }

    let seeked = seek_into_hold(&joined, 0.65);
    let expected_hold = expected_decoded_luma(script_luma(20));
    assert!(
        (seeked - expected_hold).abs() < 14.0,
        "seek into static hold decoded {seeked:.1}, expected {expected_hold:.1}"
    );
}

fn seek_into_hold(path: &Path, seconds: f64) -> f64 {
    let mut input = ffmpeg::format::input(path).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    let tb = f64::from(stream.time_base());
    let context = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).unwrap();
    let mut decoder = context.decoder().video().unwrap();
    let seek_ts = (seconds / tb).round() as i64;
    input.seek(seek_ts, ..seek_ts).unwrap();
    let mut frame = ffmpeg::frame::Video::empty();
    let mut decoded = Vec::new();
    for (stream, packet) in input.packets() {
        if stream.index() != index {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        while decoder.receive_frame(&mut frame).is_ok() {
            let width = frame.width() as usize;
            let height = frame.height() as usize;
            let stride = frame.stride(0);
            let data = frame.data(0);
            let mut sum = 0u64;
            for row in 0..height {
                for &byte in &data[row * stride..row * stride + width] {
                    sum += u64::from(byte);
                }
            }
            let mean = sum as f64 / (width * height) as f64;
            let pts = frame.pts().unwrap_or(0) as f64 * tb;
            decoded.push((pts, mean));
            if pts >= seconds {
                return mean;
            }
        }
    }
    decoded.last().map_or(f64::NAN, |(_, mean)| *mean)
}

#[cfg(target_os = "macos")]
mod macos_screen_muxer {
    use super::*;
    use cap_recording::{
        MacOSFragmentedM4SMuxer, MacOSFragmentedM4SMuxerConfig, Muxer, TaskPool, VideoMuxer,
        screen_capture,
    };
    use cidre::{arc, cm, cv};
    use std::sync::{Arc, atomic::AtomicBool};

    fn nv12_sample(luma: u8, marker: usize) -> arc::R<cm::SampleBuf> {
        let (width, height) = (64usize, 48usize);
        let mut pixel_buf = cv::PixelBuf::new(width, height, cv::PixelFormat::_420V, None).unwrap();
        unsafe {
            pixel_buf
                .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                .result()
                .unwrap();
            let image = pixel_buf.as_ref();
            let y = image.plane_base_address(0) as *mut u8;
            let y_stride = image.plane_bytes_per_row(0);
            for row in 0..height {
                for col in 0..width {
                    *y.add(row * y_stride + col) = luma;
                }
            }
            let bar_width = 8usize.min(width);
            let bar_x = marker % (width - bar_width + 1);
            for row in 8..24.min(height) {
                for col in bar_x..bar_x + bar_width {
                    *y.add(row * y_stride + col) = 235;
                }
            }
            let uv = image.plane_base_address(1) as *mut u8;
            let uv_stride = image.plane_bytes_per_row(1);
            for row in 0..height.div_ceil(2) {
                for col in 0..width {
                    *uv.add(row * uv_stride + col) = 128;
                }
            }
            pixel_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
        }
        let format_desc = cm::VideoFormatDesc::with_image_buf(&pixel_buf).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 30),
            pts: cm::Time::zero(),
            dts: cm::Time::invalid(),
        };
        cm::SampleBuf::with_image_buf(
            &pixel_buf,
            true,
            None,
            std::ptr::null(),
            format_desc.as_ref(),
            &timing,
        )
        .unwrap()
    }

    fn screen_frame(sample_buf: arc::R<cm::SampleBuf>) -> screen_capture::VideoFrame {
        screen_capture::VideoFrame {
            sample_buf,
            timestamp: Timestamp::Instant(std::time::Instant::now()),
            capture: None,
        }
    }

    fn send_frame(muxer: &mut MacOSFragmentedM4SMuxer, luma: u8, timestamp: Duration) {
        for _ in 0..500 {
            muxer
                .send_video_frame(screen_frame(nv12_sample(luma, luma as usize)), timestamp)
                .unwrap();
            if !muxer.can_retry_video_frame(timestamp) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("encoder never accepted frame at {timestamp:?}");
    }

    #[tokio::test]
    async fn macos_fragmented_screen_muxer_holds_identical_pixel_buffers() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let display = temp.path().join("display");
        let info = VideoInfo::from_raw(RawVideoFormat::Nv12, 64, 48, 30);
        let mut tasks = TaskPool::default();
        let mut muxer = MacOSFragmentedM4SMuxer::setup(
            MacOSFragmentedM4SMuxerConfig {
                timed_fragments: true,
                segment_duration: Duration::from_secs(2),
                max_frame_hold: Some(Duration::from_millis(400)),
                ..Default::default()
            },
            display.clone(),
            Some(info),
            None,
            Arc::new(AtomicBool::new(false)),
            &mut tasks,
        )
        .await
        .unwrap();

        for frame in 0..FRAMES {
            let timestamp = Duration::from_micros(frame * 1_000_000 / FPS);
            send_frame(&mut muxer, script_luma(frame), timestamp);
        }
        let tail_timestamp = Duration::from_micros(FRAMES * 1_000_000 / FPS + 100_000);
        send_frame(&mut muxer, script_luma(FRAMES - 1), tail_timestamp);
        muxer.finish(Duration::ZERO).unwrap().unwrap();
        drop(muxer);

        let joined = temp.path().join("joined.mp4");
        concat_segments(&display, &joined);
        assert!(probe_video_can_decode(&joined).unwrap());
        let duration = get_media_duration(&joined).unwrap();
        assert!(
            duration >= Duration::from_millis(3_000) && duration <= Duration::from_millis(3_250),
            "muxed duration {duration:?}"
        );
        let packets = read_packet_pts_and_durations(&joined);
        assert!(
            packets.len() >= 27 && packets.len() <= 35,
            "macOS muxer must hold identical pixel buffers: {} packets",
            packets.len()
        );
        let decoded = decode_luma_frames(&joined);
        assert!(!decoded.is_empty());
        for sample in [0.6, 1.4, 2.8] {
            let (_, luma) = frame_at(&decoded, sample);
            let expected = expected_decoded_luma(script_luma((sample * FPS as f64).floor() as u64));
            assert!(
                (luma - expected).abs() < 16.0,
                "sample {sample}s decoded luma {luma:.1} vs {expected:.1}"
            );
        }
    }
}
