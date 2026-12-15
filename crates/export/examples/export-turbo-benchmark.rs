//! Run: cargo run --release -p cap-export --example export-turbo-benchmark -- <project.cap> <output.mp4> [WIDTH] [HEIGHT] [FPS] [standard|turbo]
//!
//! `TURBO_BENCH_CHUNKS` pins the chunk count, `TURBO_BENCH_RESERVED=1` exports
//! through a reserved output file like the CLI, `TURBO_BENCH_SEAM_FRAMES` and
//! `TURBO_BENCH_REFERENCE` compare decoded seam frames against a reference
//! export.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings},
};
use cap_project::XY;

/// CPU seconds used and peak resident bytes so far.
#[cfg(unix)]
fn usage() -> (f64, u64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    let usage = unsafe { usage.assume_init() };
    let secs = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
    #[cfg(target_os = "macos")]
    let peak = usage.ru_maxrss as u64;
    #[cfg(not(target_os = "macos"))]
    let peak = usage.ru_maxrss as u64 * 1024;
    (secs(usage.ru_utime) + secs(usage.ru_stime), peak)
}

#[cfg(not(unix))]
fn usage() -> (f64, u64) {
    (0.0, 0)
}

fn top_level_boxes(path: &Path) -> std::io::Result<Vec<(String, u64)>> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut boxes = Vec::new();
    let mut offset = 0u64;
    while offset + 8 <= len {
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        let kind = String::from_utf8_lossy(&header[4..8]).into_owned();
        let size = if header[0..4] == [0, 0, 0, 1] {
            let mut extended = [0u8; 8];
            file.read_exact(&mut extended)?;
            u64::from_be_bytes(extended)
        } else {
            u64::from(u32::from_be_bytes(header[0..4].try_into().unwrap()))
        };
        if size < 8 {
            break;
        }
        boxes.push((kind, size));
        offset += size;
    }
    Ok(boxes)
}

type DecodedFrame = (Vec<u8>, usize, usize, usize);

fn decode_frames(
    path: &Path,
    wanted: &BTreeSet<u32>,
) -> anyhow::Result<BTreeMap<u32, DecodedFrame>> {
    let mut input = ffmpeg::format::input(&path)?;
    let (stream_index, parameters) = {
        let streams = input.streams();
        let stream = streams
            .best(ffmpeg::media::Type::Video)
            .ok_or_else(|| anyhow::anyhow!("no video stream in {}", path.display()))?;
        (stream.index(), stream.parameters())
    };
    let context = ffmpeg::codec::context::Context::from_parameters(parameters)?;
    let mut decoder = context.decoder().video()?;
    let mut decoded = BTreeMap::new();
    let mut frame_index = 0u32;
    let mut frame = ffmpeg::frame::Video::empty();
    let mut keep = |frame: &ffmpeg::frame::Video, index: u32| {
        if !wanted.contains(&index) {
            return;
        }
        let stride = frame.stride(0);
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let mut luma = Vec::with_capacity(width * height);
        let data = frame.data(0);
        for row in 0..height {
            luma.extend_from_slice(&data[row * stride..row * stride + width]);
        }
        decoded.insert(index, (luma, width, height, stride));
    };
    for (stream, packet) in input.packets() {
        if stream.index() != stream_index {
            continue;
        }
        decoder.send_packet(&packet)?;
        while decoder.receive_frame(&mut frame).is_ok() {
            keep(&frame, frame_index);
            frame_index += 1;
        }
    }
    decoder.send_eof()?;
    while decoder.receive_frame(&mut frame).is_ok() {
        keep(&frame, frame_index);
        frame_index += 1;
    }
    drop(keep);
    Ok(decoded)
}

fn probe(path: &Path) -> anyhow::Result<serde_json::Value> {
    let boxes = top_level_boxes(path)?;
    let moov = boxes.iter().position(|(kind, _)| kind == "moov");
    let mdat = boxes.iter().position(|(kind, _)| kind == "mdat");
    let faststart = matches!((moov, mdat), (Some(m), Some(d)) if m < d);
    let mdat_offset = boxes
        .iter()
        .take_while(|(kind, _)| kind != "mdat")
        .map(|(_, size)| *size)
        .sum::<u64>();
    let mut input = ffmpeg::format::input(&path)?;
    let video = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| anyhow::anyhow!("no video stream"))?;
    let stream_index = video.index();
    let mut video_packets = 0u32;
    let mut last_pts = None;
    let mut first_pts = None;
    for (stream, packet) in input.packets() {
        if stream.index() != stream_index {
            continue;
        }
        video_packets += 1;
        if first_pts.is_none() {
            first_pts = packet.pts();
        }
        last_pts = packet.pts();
    }
    let decode_check = std::env::var_os("TURBO_BENCH_NO_DECODE").is_none();
    let decoded_frames = if decode_check {
        let mut input = ffmpeg::format::input(&path)?;
        let (stream_index, parameters) = {
            let streams = input.streams();
            let stream = streams
                .best(ffmpeg::media::Type::Video)
                .ok_or_else(|| anyhow::anyhow!("no video stream"))?;
            (stream.index(), stream.parameters())
        };
        let mut decoder = ffmpeg::codec::context::Context::from_parameters(parameters)?
            .decoder()
            .video()?;
        let mut frames = 0u32;
        let mut frame = ffmpeg::frame::Video::empty();
        for (stream, packet) in input.packets() {
            if stream.index() != stream_index {
                continue;
            }
            decoder.send_packet(&packet)?;
            while decoder.receive_frame(&mut frame).is_ok() {
                frames += 1;
            }
        }
        decoder.send_eof()?;
        while decoder.receive_frame(&mut frame).is_ok() {
            frames += 1;
        }
        frames
    } else {
        video_packets
    };
    let mut summary = serde_json::json!({
        "faststart": faststart,
        "moovBeforeMdat": faststart,
        "moovOffset": moov.map(|index| boxes[..index].iter().map(|(_, size)| *size).sum::<u64>()),
        "mdatOffset": mdat_offset,
        "videoPackets": video_packets,
        "decodedFrames": decoded_frames,
        "firstPts": first_pts,
        "lastPts": last_pts,
    });
    if let (Ok(seams), Ok(reference)) = (
        std::env::var("TURBO_BENCH_SEAM_FRAMES"),
        std::env::var("TURBO_BENCH_REFERENCE"),
    ) {
        let wanted: BTreeSet<u32> = seams
            .split(',')
            .filter_map(|value| value.trim().parse().ok())
            .collect();
        let mut with_neighbors = wanted.clone();
        for frame in &wanted {
            if *frame > 0 {
                with_neighbors.insert(frame - 1);
            }
        }
        let output_frames = decode_frames(path, &with_neighbors)?;
        let reference_frames = decode_frames(Path::new(&reference), &with_neighbors)?;
        let mut seam_diff = BTreeMap::new();
        let mut seam_motion = BTreeMap::new();
        for frame in &wanted {
            if let (Some(out), Some(reference)) =
                (output_frames.get(frame), reference_frames.get(frame))
            {
                let count = out.0.len().min(reference.0.len());
                let diff = out
                    .0
                    .iter()
                    .zip(&reference.0)
                    .take(count)
                    .map(|(a, b)| f64::from(a.abs_diff(*b)))
                    .sum::<f64>()
                    / count.max(1) as f64;
                seam_diff.insert(frame.to_string(), diff);
                if *frame > 0
                    && let (Some(out_prev), Some(ref_prev)) = (
                        output_frames.get(&(frame - 1)),
                        reference_frames.get(&(frame - 1)),
                    )
                {
                    let count_prev = out.0.len().min(out_prev.0.len());
                    let out_motion = out
                        .0
                        .iter()
                        .zip(&out_prev.0)
                        .take(count_prev)
                        .map(|(a, b)| f64::from(a.abs_diff(*b)))
                        .sum::<f64>()
                        / count_prev.max(1) as f64;
                    let ref_motion = reference
                        .0
                        .iter()
                        .zip(&ref_prev.0)
                        .take(count_prev)
                        .map(|(a, b)| f64::from(a.abs_diff(*b)))
                        .sum::<f64>()
                        / count_prev.max(1) as f64;
                    seam_motion.insert(frame.to_string(), (out_motion, ref_motion));
                }
            }
        }
        if let Some(object) = summary.as_object_mut() {
            object.insert(
                "seamMeanAbsDiff".into(),
                serde_json::to_value(&seam_diff).unwrap_or_default(),
            );
            object.insert(
                "seamMotion".into(),
                serde_json::to_value(
                    seam_motion
                        .iter()
                        .map(|(frame, (out, reference))| {
                            (
                                frame.clone(),
                                serde_json::json!({"output": out, "reference": reference}),
                            )
                        })
                        .collect::<BTreeMap<_, _>>(),
                )
                .unwrap_or_default(),
            );
        }
    }
    Ok(summary)
}

async fn run(
    project_path: PathBuf,
    output_path: PathBuf,
    size: XY<u32>,
    fps: u32,
    turbo: bool,
) -> anyhow::Result<()> {
    let _ = std::fs::remove_file(&output_path);
    let reserved = std::env::var_os("TURBO_BENCH_RESERVED").is_some();
    let cancel = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let (cpu_started, _) = usage();
    let builder = ExporterBase::builder(project_path).with_output_path(output_path.clone());
    let builder = if reserved {
        let _ = std::fs::remove_file(&output_path);
        drop(std::fs::File::create(&output_path)?);
        builder.with_reserved_output(output_path.clone(), output_path.clone(), true)
    } else {
        builder
    };
    let base = builder
        .build_for_mp4(cancel)
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let total = base.total_frames(fps);
    let prepared_ms = started.elapsed().as_secs_f64() * 1000.0;
    let settings = Mp4ExportSettings {
        fps,
        resolution_base: size,
        compression: match std::env::var("TURBO_BENCH_COMPRESSION").as_deref() {
            Ok("social") => ExportCompression::Social,
            Ok("web") => ExportCompression::Web,
            Ok("potato") => ExportCompression::Potato,
            _ => ExportCompression::Maximum,
        },
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: std::env::var_os("TURBO_BENCH_OPTIMIZE").is_some(),
    };
    let path = if turbo {
        let options = cap_export::mp4::turbo::TurboOptions {
            chunks: std::env::var("TURBO_BENCH_CHUNKS")
                .ok()
                .and_then(|value| value.parse().ok()),
            strict: std::env::var("TURBO_BENCH_STRICT").is_ok(),
        };
        settings
            .export_prepared_turbo(base, options, |_| true)
            .await
    } else {
        settings.export_prepared(base, |_| true).await
    }
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    let wall = started.elapsed().as_secs_f64();
    let (cpu, peak) = usage();
    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    let probe =
        probe(&path).unwrap_or_else(|error| serde_json::json!({"error": error.to_string()}));
    println!(
        "{}",
        serde_json::json!({
            "mode": if turbo { "turbo" } else { "standard" },
            "reserved": reserved,
            "frames": total,
            "width": size.x,
            "height": size.y,
            "fps": fps,
            "prepareMs": prepared_ms,
            "wallSecs": wall,
            "exportFps": f64::from(total) / wall,
            "cpuSecs": cpu - cpu_started,
            "peakRssMb": peak as f64 / 1_048_576.0,
            "bytes": bytes,
            "probe": probe,
        })
    );
    Ok(())
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let mut arguments = std::env::args().skip(1);
    let project_path = arguments
        .next()
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Pass a studio .cap project path"))?;
    let output_path = arguments
        .next()
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Pass an output .mp4 path"))?;
    let mut number = |default: u32| {
        arguments
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let size = XY::new(number(1920), number(1080));
    let fps = number(60);
    let turbo = std::env::args().any(|argument| argument == "turbo");

    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(16 * 1024 * 1024)
        .enable_all()
        .build()?
        .block_on(run(project_path, output_path, size, fps, turbo))
}
