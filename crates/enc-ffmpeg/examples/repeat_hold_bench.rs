use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
use cap_media_info::{RawVideoFormat, VideoInfo};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const FPS: u64 = 30;
const CAPTURE_SECS: u64 = 600;
const HOLD_LIMIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Content {
    kind: u8,
    revision: u32,
}

fn fixture() -> Vec<Content> {
    let mut frames = Vec::with_capacity((CAPTURE_SECS * FPS) as usize);
    let mut cycle = 0u32;
    while frames.len() < (CAPTURE_SECS * FPS) as usize {
        let revision = cycle & 0xff;
        for _ in 0..240 {
            frames.push(Content { kind: 0, revision });
        }
        let mut typing_revision = 0u32;
        for frame in 0..45 {
            if frame % 5 == 0 {
                typing_revision += 1;
            }
            frames.push(Content {
                kind: 1,
                revision: typing_revision + revision,
            });
        }
        for frame in 0..15 {
            frames.push(Content {
                kind: 2,
                revision: frame + revision,
            });
        }
        cycle += 1;
    }
    frames.truncate((CAPTURE_SECS * FPS) as usize);
    frames
}

fn make_frame(content: Content) -> ffmpeg::frame::Video {
    let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, WIDTH, HEIGHT);
    let luma: u8 = match content.kind {
        0 => 40 + (content.revision % 6) as u8 * 30,
        1 => 60 + (content.revision % 5) as u8 * 32,
        _ => 50 + (content.revision % 10) as u8 * 18,
    };
    let stride = frame.stride(0);
    let uv_stride = frame.stride(1);
    {
        let y = frame.data_mut(0);
        for row in 0..HEIGHT as usize {
            y[row * stride..row * stride + WIDTH as usize].fill(luma);
        }
        if content.kind != 0 {
            let bar_x = ((content.revision * 23) % (WIDTH - 48)) as usize;
            let bar_y = if content.kind == 1 { 120 } else { 40 };
            let bar_width = if content.kind == 1 { 24 } else { 64 };
            for row in bar_y..bar_y + 80.min(HEIGHT as usize - bar_y) {
                y[row * stride + bar_x..row * stride + bar_x + bar_width].fill(230);
            }
        }
    }
    {
        let uv = frame.data_mut(1);
        for row in 0..(HEIGHT as usize).div_ceil(2) {
            uv[row * uv_stride..row * uv_stride + WIDTH as usize].fill(128);
        }
    }
    frame
}

fn video_info() -> VideoInfo {
    VideoInfo::from_raw(RawVideoFormat::Nv12, WIDTH, HEIGHT, FPS as u32)
}

#[cfg(unix)]
fn cpu_times() -> (f64, f64) {
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        (
            usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1e6,
            usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1e6,
        )
    }
}

#[cfg(not(unix))]
fn cpu_times() -> (f64, f64) {
    (0.0, 0.0)
}

fn output_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter_map(|entry| entry.metadata().ok())
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len())
                .sum()
        })
        .unwrap_or(0)
}

fn main() {
    ffmpeg::init().unwrap();
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "/tmp/cap-repeat-bench-after".to_string()),
    );
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let frames = fixture();
    let interval = Duration::from_micros(1_000_000 / FPS);
    let (cpu_u0, cpu_s0) = cpu_times();
    let start = Instant::now();
    let mut encoder = SegmentedVideoEncoder::init_write_behind(
        dir.clone(),
        video_info(),
        SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(2),
            ..Default::default()
        },
        true,
    )
    .unwrap();
    let mut encoded = 0u64;
    let mut skipped = 0u64;
    let mut last_content: Option<Content> = None;
    let mut last_encoded: Option<Duration> = None;
    let mut hold_until: Option<Duration> = None;
    for (index, content) in frames.iter().enumerate() {
        let timestamp = Duration::from_micros(index as u64 * 1_000_000 / FPS);
        let repeat = last_content == Some(*content);
        if repeat && let Some(last) = last_encoded {
            let end = timestamp + interval;
            if end.saturating_sub(last) <= HOLD_LIMIT {
                hold_until = Some(hold_until.map_or(end, |held| held.max(end)));
                skipped += 1;
                continue;
            }
        }
        last_content = Some(*content);
        encoder
            .queue_frame(make_frame(*content), timestamp)
            .unwrap();
        last_encoded = Some(timestamp);
        hold_until = None;
        encoded += 1;
    }
    if let Some(end) = hold_until {
        encoder.set_last_frame_end(end);
    }
    let encode_elapsed = start.elapsed();
    let finish_start = Instant::now();
    encoder.finish().unwrap();
    let finish_elapsed = finish_start.elapsed();
    let packets = encoder.packets_written();
    drop(encoder);
    let (cpu_u1, cpu_s1) = cpu_times();
    let total = start.elapsed();
    let bytes = output_bytes(&dir);
    let mut segments: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "m4s"))
        .collect();
    segments.sort();
    let joined = dir.join("joined.mp4");
    cap_enc_ffmpeg::remux::concatenate_m4s_segments_with_init(
        &dir.join("init.mp4"),
        &segments,
        &joined,
    )
    .unwrap();
    let remux_duration_ms = cap_enc_ffmpeg::remux::get_media_duration(&joined)
        .map(|duration| duration.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    println!(
        "{{\"mode\":\"after\",\"captured\":{},\"encoded\":{},\"skipped_repeats\":{},\"packets\":{},\"bytes\":{},\"encode_ms\":{:.1},\"finish_ms\":{:.1},\"total_ms\":{:.1},\"cpu_user_ms\":{:.1},\"cpu_sys_ms\":{:.1},\"remux_duration_ms\":{:.1},\"hold_limit_ms\":{}}}",
        frames.len(),
        encoded,
        skipped,
        packets,
        bytes,
        encode_elapsed.as_secs_f64() * 1000.0,
        finish_elapsed.as_secs_f64() * 1000.0,
        total.as_secs_f64() * 1000.0,
        (cpu_u1 - cpu_u0) * 1000.0,
        (cpu_s1 - cpu_s0) * 1000.0,
        remux_duration_ms,
        HOLD_LIMIT.as_millis()
    );
}
