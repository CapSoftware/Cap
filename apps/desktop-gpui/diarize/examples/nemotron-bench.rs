//! nemotron-bench <model.onnx> [--mode after-stop|live|schedule] [--minutes N] [--pace-ms N] [--threads N] [--wait-idle]
//! Feeds a synthetic meeting (both tracks, 10 s of meeting per 4 s segment each) through
//! NemoRunner and reports feed, Stop->voices latency and CPU time.

use std::time::{Duration, Instant};

use cap_diarize::Track;
use cap_diarize::nemotron::{NemoRunner, OnnxNemotron, Schedule};

#[cfg(unix)]
fn process_cpu() -> Duration {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    assert_eq!(result, 0);
    let time = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    time(usage.ru_utime) + time(usage.ru_stime)
}

#[cfg(not(unix))]
fn process_cpu() -> Duration {
    Duration::ZERO
}

fn segment(start_ms: u64, samples: usize, track: u64) -> Vec<f32> {
    (0..samples)
        .map(|i| {
            let t = (start_ms * 16 + i as u64) as f32 / 16_000.0;
            let voice = if track == 0 { 180.0 } else { 320.0 };
            let syllable =
                0.6 + 0.4 * (2.0 * std::f32::consts::PI * (2.0 + track as f32) * t).sin();
            let tone = (2.0 * std::f32::consts::PI * voice * t).sin();
            let noise = ((i as u32)
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223)
                >> 8) as f32
                / 16_777_216.0
                - 0.5;
            0.35 * syllable * tone + 0.05 * noise
        })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let model_path = &args[0];
    let arg = |name: &str, default: &str| -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
            .or_else(|| Some(default.to_string()))
    };
    let mode = arg("--mode", "schedule").unwrap();
    let minutes: f64 = arg("--minutes", "60").unwrap().parse().unwrap();
    let pace_ms: u64 = arg("--pace-ms", "0").unwrap().parse().unwrap();
    let threads: usize = arg("--threads", "2").unwrap().parse().unwrap();
    let wait_idle = args.iter().any(|a| a == "--wait-idle");
    let meeting_ms = minutes * 60_000.0;
    let schedule = match mode.as_str() {
        "after-stop" => Schedule::AfterStop,
        "live" => Schedule::Live,
        _ => Schedule::for_this_machine(),
    };
    let model = OnnxNemotron::load(std::path::Path::new(model_path), threads).expect("model");
    let runner = NemoRunner::start_with(Box::new(model), schedule, || {});
    let segments = (minutes * 6.0).round() as u64;
    let samples = 4 * 16_000usize;
    let feed_started = Instant::now();
    let cpu_before = process_cpu();
    let mut capture = Duration::ZERO;
    for k in 0..segments {
        for track in 0..2u64 {
            let start_ms = k * 10_000 + track * 5_000;
            let audio = segment(start_ms, samples, track);
            let push_started = Instant::now();
            runner.push(
                if track == 0 {
                    Track::Mic
                } else {
                    Track::System
                },
                start_ms,
                &audio,
            );
            capture += push_started.elapsed();
            if pace_ms > 0 {
                std::thread::sleep(Duration::from_millis(pace_ms));
            }
        }
        if wait_idle {
            runner.wait_idle();
        }
    }
    let feed_wall = feed_started.elapsed();
    let cpu_after_feed = process_cpu();
    let stop_started = Instant::now();
    let (voices, stats) = runner.finish_with_stats();
    let voices = voices.expect("voices");
    let post_stop = stop_started.elapsed();
    let cpu_after_stop = process_cpu();
    let voices_count: Vec<usize> = voices.iter().map(|v| v.voices()).collect();
    let frames: Vec<usize> = voices.iter().map(|v| v.frames()).collect();
    let capture_meeting_share = capture.as_secs_f64() / (meeting_ms / 1000.0).max(1e-9) * 100.0;
    println!(
        "{{\"mode\":\"{mode}\",\"schedule\":\"{schedule:?}\",\"minutes\":{minutes},\"feedWallMs\":{},\"captureUs\":{},\"captureMeetingPct\":{:.4},\"feedCpuMs\":{},\"stopCpuMs\":{},\"liveSegments\":{},\"deferredSegments\":{},\"spoolFiles\":{},\"spooledSegments\":{},\"liveSteps\":{},\"stopSteps\":{},\"postStopMs\":{},\"voices\":{voices_count:?},\"frames\":{frames:?}}}",
        feed_wall.as_millis(),
        capture.as_micros(),
        capture_meeting_share,
        cpu_after_feed.saturating_sub(cpu_before).as_millis(),
        cpu_after_stop.saturating_sub(cpu_after_feed).as_millis(),
        stats.live_segments,
        stats.deferred_segments,
        stats.spool_files,
        stats.spooled_segments,
        stats.live_steps,
        stats.stop_steps,
        post_stop.as_millis(),
    );
}
