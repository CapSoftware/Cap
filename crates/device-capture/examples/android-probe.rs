use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

use cap_device_capture::{
    DeviceDescriptor, DeviceStatus,
    android::{self, AndroidSession, SessionOptions, VideoEvent},
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let devices = wait_for_probed_devices(Duration::from_secs(5));
    if devices.is_empty() {
        println!("no android devices (is an adb server running?)");
    }
    for device in &devices {
        println!(
            "{} | {} | {:?} | maker {:?} model {:?} product {:?} | screen {:?} | corner radius {:?}",
            device.id,
            device.name,
            device.status,
            device.manufacturer,
            device.model,
            device.product_type,
            device.screen_size,
            device.screen_corner_radius_px
        );
    }

    let Some(pos) = args.iter().position(|a| a == "--record") else {
        return;
    };
    let secs: u64 = args
        .get(pos + 1)
        .and_then(|s| s.parse().ok())
        .expect("--record <secs> <out-dir>");
    let out_dir = PathBuf::from(args.get(pos + 2).expect("--record <secs> <out-dir>"));
    let serial = flag_value(&args, "--serial").or_else(|| {
        devices
            .iter()
            .find(|d| d.status == DeviceStatus::Ready)
            .and_then(|d| DeviceDescriptor::parse_id(&d.id))
            .map(|(_, serial)| serial.to_string())
    });
    let Some(serial) = serial else {
        eprintln!("no ready device to record");
        std::process::exit(1);
    };
    let options = SessionOptions {
        audio: !args.iter().any(|a| a == "--no-audio"),
        max_size: flag_value(&args, "--max-size")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        ..SessionOptions::default()
    };
    if let Err(err) = record(&serial, options, Duration::from_secs(secs), &out_dir) {
        eprintln!("recording failed: {err}");
        std::process::exit(1);
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let pos = args.iter().position(|a| a == flag)?;
    args.get(pos + 1).cloned()
}

fn wait_for_probed_devices(timeout: Duration) -> Vec<DeviceDescriptor> {
    let deadline = Instant::now() + timeout;
    loop {
        let devices = android::list_devices();
        let pending = devices
            .iter()
            .any(|d| d.status == DeviceStatus::Ready && d.manufacturer.is_none());
        if !pending || Instant::now() >= deadline {
            return devices;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[derive(Default)]
struct VideoStats {
    resolution: Option<(u32, u32)>,
    packets: u64,
    keyframes: u64,
    first_pts: Option<u64>,
    last_pts: u64,
    last_key_pts: Option<u64>,
    max_key_gap_us: u64,
    first: Option<(u64, Instant)>,
    offsets_ms: Vec<f64>,
    trace: String,
}

fn record(
    serial: &str,
    options: SessionOptions,
    duration: Duration,
    out_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(out_dir)?;
    let mut video_file = BufWriter::new(File::create(out_dir.join("video.h264"))?);
    let mut audio_file = BufWriter::new(File::create(out_dir.join("audio.pcm"))?);

    let started = Instant::now();
    let mut session = android::start_session(serial, options)?;
    let video = session.video.take().expect("video stream");
    println!(
        "session started in {:?} on {} (audio {})",
        started.elapsed(),
        session.device_name,
        if session.audio.is_some() {
            "requested"
        } else {
            "off"
        }
    );

    let mut stats = VideoStats::default();
    let mut audio_packets = 0u64;
    let mut audio_bytes = 0u64;
    let mut first_audio_pts = None;
    let mut last_audio_pts = 0u64;
    let mut video_closed = false;
    let mut first_packet_at = None;
    let deadline = Instant::now() + duration;

    while Instant::now() < deadline && !video_closed {
        match video.recv_timeout(Duration::from_millis(20)) {
            Ok(event) => {
                handle_video(event, &mut stats, &mut video_file)?;
                if stats.packets > 0 && first_packet_at.is_none() {
                    first_packet_at = Some(started.elapsed());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                println!("video channel closed");
                video_closed = true;
            }
        }
        if let Some(audio) = &session.audio {
            loop {
                match audio.try_recv() {
                    Ok(packet) => {
                        audio_packets += 1;
                        audio_bytes += packet.data.len() as u64;
                        first_audio_pts.get_or_insert(packet.pts_us);
                        last_audio_pts = packet.pts_us;
                        audio_file.write_all(&packet.data)?;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        println!("audio channel closed");
                        session.audio = None;
                        break;
                    }
                }
            }
        }
    }

    let keyframe_probe = if video_closed {
        None
    } else {
        Some(measure_keyframe_request(&session, &video))
    };

    let stop_started = Instant::now();
    session.stop();
    let stop_took = stop_started.elapsed();
    video_file.flush()?;
    audio_file.flush()?;
    std::fs::write(
        out_dir.join("packets.csv"),
        format!("pts_us,arrival_ms,keyframe,bytes\n{}", stats.trace),
    )?;

    let span_s = stats
        .first_pts
        .map(|first| stats.last_pts.saturating_sub(first) as f64 / 1e6)
        .unwrap_or(0.0);
    let fps = if span_s > 0.0 {
        (stats.packets.saturating_sub(1)) as f64 / span_s
    } else {
        0.0
    };
    let mut offsets = stats.offsets_ms.clone();
    offsets.sort_by(f64::total_cmp);
    let floor = offsets.first().copied().unwrap_or(0.0);
    let jitter: Vec<f64> = offsets.iter().map(|v| v - floor).collect();
    let audio_seconds = audio_bytes as f64
        / f64::from(
            AndroidSession::AUDIO_SAMPLE_RATE
                * u32::from(AndroidSession::AUDIO_CHANNELS)
                * u32::from(AndroidSession::AUDIO_BYTES_PER_SAMPLE),
        );

    println!("resolution: {:?}", stats.resolution);
    println!("first packet after: {first_packet_at:?}");
    println!(
        "video packets: {} keyframes: {} max keyframe gap: {:.3} s",
        stats.packets,
        stats.keyframes,
        stats.max_key_gap_us as f64 / 1e6
    );
    println!("average fps: {fps:.2} over {span_s:.2} s of device time");
    println!(
        "audio packets: {audio_packets} ({audio_seconds:.2} s of PCM, device span {:.2} s)",
        first_audio_pts
            .map(|first| last_audio_pts.saturating_sub(first) as f64 / 1e6)
            .unwrap_or(0.0)
    );
    println!(
        "latency floor relative to first packet: {floor:.2} ms; arrival jitter above floor p50 {:.2} ms p95 {:.2} ms",
        percentile(&jitter, 0.50),
        percentile(&jitter, 0.95)
    );
    if let Some(probe) = keyframe_probe {
        println!("keyframe after request: {probe:?}");
    }
    println!("stop took {stop_took:?}");
    Ok(())
}

fn handle_video(
    event: VideoEvent,
    stats: &mut VideoStats,
    out: &mut impl Write,
) -> std::io::Result<()> {
    match event {
        VideoEvent::Session { width, height } => stats.resolution = Some((width, height)),
        VideoEvent::Config { data } => out.write_all(&data)?,
        VideoEvent::Packet {
            data,
            pts_us,
            keyframe,
            arrival,
        } => {
            out.write_all(&data)?;
            stats.packets += 1;
            stats.first_pts.get_or_insert(pts_us);
            stats.last_pts = pts_us;
            if keyframe {
                stats.keyframes += 1;
                if let Some(previous) = stats.last_key_pts {
                    stats.max_key_gap_us =
                        stats.max_key_gap_us.max(pts_us.saturating_sub(previous));
                }
                stats.last_key_pts = Some(pts_us);
            }
            let (first_pts, first_arrival) = *stats.first.get_or_insert((pts_us, arrival));
            let arrival_ms = arrival
                .saturating_duration_since(first_arrival)
                .as_secs_f64()
                * 1e3;
            let pts_ms = pts_us.saturating_sub(first_pts) as f64 / 1e3;
            stats.offsets_ms.push(arrival_ms - pts_ms);
            stats.trace.push_str(&format!(
                "{},{arrival_ms:.3},{},{}\n",
                pts_us.saturating_sub(first_pts),
                u8::from(keyframe),
                data.len()
            ));
        }
    }
    Ok(())
}

fn measure_keyframe_request(
    session: &AndroidSession,
    video: &std::sync::mpsc::Receiver<VideoEvent>,
) -> Option<Duration> {
    while video.try_recv().is_ok() {}
    let asked = Instant::now();
    session.request_keyframe().ok()?;
    let deadline = asked + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(VideoEvent::Packet { keyframe: true, .. }) =
            video.recv_timeout(Duration::from_millis(50))
        {
            return Some(asked.elapsed());
        }
    }
    None
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * q).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}
