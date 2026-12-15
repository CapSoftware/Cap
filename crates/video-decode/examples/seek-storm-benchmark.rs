use std::path::PathBuf;
use std::time::Instant;

#[cfg(target_os = "macos")]
fn main() {
    use cap_video_decode::AVAssetReaderDecoder;
    use cidre::cv::pixel_buffer::LockFlags;
    use std::io::Write;

    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let path = PathBuf::from(arg("--video").expect("--video required"));
    let seeks: usize = arg("--seeks").and_then(|v| v.parse().ok()).unwrap_or(500);
    let mut seed: u64 = arg("--seed").and_then(|v| v.parse().ok()).unwrap_or(12345);
    let hashes = arg("--hashes");

    let rt = tokio::runtime::Runtime::new().unwrap();
    let handle = rt.handle().clone();
    let mut decoder = AVAssetReaderDecoder::new(path, handle).unwrap();
    let duration = decoder
        .keyframe_index()
        .map(|k| k.duration_secs() as f32)
        .filter(|d| *d > 0.0)
        .unwrap_or(10.0);
    let mut times = Vec::with_capacity(seeks);
    for _ in 0..seeks {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let u = ((seed >> 11) as f64) / ((1u64 << 53) as f64);
        let t = (u as f32) * (duration - 0.02);
        times.push(t);
    }

    if let Some(out) = hashes {
        let mut file = std::fs::File::create(out).unwrap();
        for &t in times.iter().take(80) {
            decoder.reset(t).unwrap();
            let mut hash: u64 = 1469598103934665603;
            for frame in decoder.frames().take(2) {
                let mut frame = frame.unwrap();
                let Some(buf) = frame.image_buf_mut() else {
                    continue;
                };
                unsafe { buf.lock_base_addr(LockFlags::READ_ONLY).result().unwrap() };
                for plane in 0..2 {
                    let stride = buf.plane_bytes_per_row(plane);
                    let height = buf.plane_height(plane);
                    let slice = unsafe {
                        std::slice::from_raw_parts(buf.plane_base_address(plane), stride * height)
                    };
                    for &b in slice {
                        hash ^= u64::from(b);
                        hash = hash.wrapping_mul(1099511628211);
                    }
                }
                unsafe { buf.unlock_lock_base_addr(LockFlags::READ_ONLY) };
                let pts = frame.pts();
                hash ^= pts.value as u64;
            }
            writeln!(file, "{t:.6} {hash:016x}").unwrap();
        }
        return;
    }

    let mut samples = Vec::with_capacity(seeks);
    let total = Instant::now();
    for &t in &times {
        let start = Instant::now();
        decoder.reset(t).unwrap();
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(decoder.current_position_secs());
    }
    let wall = total.elapsed().as_secs_f64();
    samples.sort_by(|a, b| a.total_cmp(b));
    let pct = |p: f64| samples[((p / 100.0) * (samples.len() - 1) as f64).round() as usize];
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    println!(
        "{{\"seeks\":{},\"durationSecs\":{:.3},\"wallSecs\":{:.4},\"meanMs\":{:.4},\"p50Ms\":{:.4},\"p95Ms\":{:.4},\"p99Ms\":{:.4},\"minMs\":{:.4},\"maxMs\":{:.4}}}",
        seeks,
        duration,
        wall,
        mean,
        pct(50.0),
        pct(95.0),
        pct(99.0),
        samples[0],
        samples[samples.len() - 1]
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
