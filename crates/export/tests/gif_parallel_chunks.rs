use cap_export::{ExporterBase, gif::GifExportSettings};
use cap_project::{ProjectConfiguration, XY};
use image::AnimationDecoder;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

fn create_dense_motion_project(path: &Path, width: u32, height: u32, fps: u32, duration_secs: u32) {
    fs::create_dir_all(path).unwrap();
    let filter = format!("testsrc2=size={width}x{height}:rate={fps}:duration={duration_secs}");
    let video = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &filter,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &fps.to_string(),
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        video.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&video.stderr)
    );
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "GIF parallel dense",
            "display": { "path": "display.mp4", "fps": fps }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn create_static_holds_project(path: &Path, width: u32, height: u32, fps: u32, duration_secs: u32) {
    fs::create_dir_all(path).unwrap();
    let mut concat_list = String::new();
    for sec in 0..duration_secs {
        let active_part = path.join(format!("_act_{sec}.mp4"));
        let static_part = path.join(format!("_sta_{sec}.mp4"));
        let active_filter = format!(
            "testsrc2=size={width}x{height}:rate={fps}:duration=0.4,hue=h={}",
            sec * 47
        );
        let out = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                &active_filter,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "0",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&active_part)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let hold_png = path.join(format!("_hold_{sec}.png"));
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-sseof", "-0.05", "-i"])
            .arg(&active_part)
            .args(["-frames:v", "1"])
            .arg(&hold_png)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let out = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-loop",
                "1",
                "-framerate",
                &fps.to_string(),
                "-i",
            ])
            .arg(&hold_png)
            .args([
                "-t",
                "0.6",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "0",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&static_part)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        concat_list.push_str(&format!("file '{}'\n", active_part.display()));
        concat_list.push_str(&format!("file '{}'\n", static_part.display()));
        let _ = fs::remove_file(&hold_png);
    }
    let list_path = path.join("_concat.txt");
    fs::write(&list_path, &concat_list).unwrap();
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "concat", "-safe", "0", "-i"])
        .arg(&list_path)
        .args(["-c", "copy"])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_file(&list_path);
    for sec in 0..duration_secs {
        let _ = fs::remove_file(path.join(format!("_act_{sec}.mp4")));
        let _ = fs::remove_file(path.join(format!("_sta_{sec}.mp4")));
    }

    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "GIF parallel static holds",
            "display": { "path": "display.mp4", "fps": fps }
        }))
        .unwrap(),
    )
    .unwrap();
}

async fn export_gif(
    project: &Path,
    output: &Path,
    width: u32,
    height: u32,
    fps: u32,
    chunks: Option<usize>,
    on_progress: impl FnMut(u32) -> bool + Send + 'static,
) -> Result<PathBuf, String> {
    let base = Box::pin(
        ExporterBase::builder(project.to_path_buf())
            .with_config(ProjectConfiguration::default())
            .with_output_path(output.to_path_buf())
            .build_video_only(),
    )
    .await
    .unwrap();
    let settings = GifExportSettings {
        fps,
        resolution_base: XY::new(width, height),
        quality: None,
    };
    Box::pin(settings.export_with_chunks(base, chunks, on_progress)).await
}

fn verify_ffmpeg_decode_clean(gif_path: &Path) {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(gif_path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "ffmpeg decode error for {}: status={:?} stderr={}",
        gif_path.display(),
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn verify_ffprobe_metadata(gif_path: &Path, expected_w: u32, expected_h: u32, expected_secs: f64) {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "json",
        ])
        .arg(gif_path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let stream = &json["streams"][0];
    assert_eq!(stream["width"].as_u64(), Some(u64::from(expected_w)));
    assert_eq!(stream["height"].as_u64(), Some(u64::from(expected_h)));
    let duration: f64 = json["format"]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        (duration - expected_secs).abs() <= 0.03,
        "ffprobe duration {duration:.3}s drifted from expected {expected_secs:.3}s"
    );
}

fn decode_frames_and_delays(gif_path: &Path) -> (Vec<image::RgbaImage>, Vec<u64>, usize) {
    let bytes = fs::read(gif_path).unwrap();
    let netscape_count = bytes.windows(11).filter(|w| *w == b"NETSCAPE2.0").count();
    let decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&bytes)).unwrap();
    let frames = decoder.into_frames().collect_frames().unwrap();
    let mut images = Vec::with_capacity(frames.len());
    let mut delays_ms = Vec::with_capacity(frames.len());
    for frame in frames {
        let (num, den) = frame.delay().numer_denom_ms();
        delays_ms.push(u64::from(num) / u64::from(den.max(1)));
        images.push(frame.into_buffer());
    }
    (images, delays_ms, netscape_count)
}

fn sample_frame_at_ms<'a>(
    images: &'a [image::RgbaImage],
    delays_ms: &[u64],
    time_ms: u64,
) -> &'a image::RgbaImage {
    let mut acc = 0u64;
    for (img, &d) in images.iter().zip(delays_ms) {
        acc += d;
        if time_ms < acc {
            return img;
        }
    }
    images.last().unwrap()
}

fn compute_luma_ssim(a: &image::RgbaImage, b: &image::RgbaImage) -> f64 {
    assert_eq!(a.dimensions(), b.dimensions());
    let (w, h) = a.dimensions();
    let to_luma = |img: &image::RgbaImage| -> Vec<f64> {
        img.pixels()
            .map(|p| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]))
            .collect()
    };
    let la = to_luma(a);
    let lb = to_luma(b);
    let c1 = (0.01 * 255.0_f64).powi(2);
    let c2 = (0.03 * 255.0_f64).powi(2);
    let block = 8u32;
    let mut ssim_sum = 0.0;
    let mut count = 0usize;
    let mut y = 0;
    while y + block <= h {
        let mut x = 0;
        while x + block <= w {
            let n = f64::from(block * block);
            let mut mean_a = 0.0;
            let mut mean_b = 0.0;
            for dy in 0..block {
                for dx in 0..block {
                    let idx = ((y + dy) * w + (x + dx)) as usize;
                    mean_a += la[idx];
                    mean_b += lb[idx];
                }
            }
            mean_a /= n;
            mean_b /= n;
            let mut var_a = 0.0;
            let mut var_b = 0.0;
            let mut cov = 0.0;
            for dy in 0..block {
                for dx in 0..block {
                    let idx = ((y + dy) * w + (x + dx)) as usize;
                    let da = la[idx] - mean_a;
                    let db = lb[idx] - mean_b;
                    var_a += da * da;
                    var_b += db * db;
                    cov += da * db;
                }
            }
            var_a /= n - 1.0;
            var_b /= n - 1.0;
            cov /= n - 1.0;
            let num = (2.0 * mean_a * mean_b + c1) * (2.0 * cov + c2);
            let den = (mean_a * mean_a + mean_b * mean_b + c1) * (var_a + var_b + c2);
            ssim_sum += num / den;
            count += 1;
            x += block;
        }
        y += block;
    }
    ssim_sum / (count.max(1) as f64)
}

#[tokio::test]
#[ignore = "requires ffmpeg, ffprobe, and a wgpu adapter"]
async fn parallel_dense_motion_gif_matches_single_chunk_quality_timing_and_seams() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("dense.cap");
    create_dense_motion_project(&project, 320, 180, 30, 3);

    let single_path = dir.path().join("single.gif");
    let parallel_path = dir.path().join("parallel.gif");

    export_gif(&project, &single_path, 320, 180, 30, Some(1), |_| true)
        .await
        .unwrap();

    let progress_log = Arc::new(Mutex::new(Vec::new()));
    let progress_capture = Arc::clone(&progress_log);
    export_gif(
        &project,
        &parallel_path,
        320,
        180,
        30,
        Some(3),
        move |frame| {
            progress_capture.lock().unwrap().push(frame);
            true
        },
    )
    .await
    .unwrap();

    let reported = progress_log.lock().unwrap();
    let expected_progress: Vec<u32> = (0..90).collect();
    assert_eq!(
        *reported, expected_progress,
        "progress must be strictly monotonic 0..90"
    );

    verify_ffmpeg_decode_clean(&single_path);
    verify_ffmpeg_decode_clean(&parallel_path);
    verify_ffprobe_metadata(&single_path, 320, 180, 3.0);
    verify_ffprobe_metadata(&parallel_path, 320, 180, 3.0);

    let (single_imgs, single_delays, single_netscape) = decode_frames_and_delays(&single_path);
    let (par_imgs, par_delays, par_netscape) = decode_frames_and_delays(&parallel_path);

    assert_eq!(single_netscape, 1);
    assert_eq!(par_netscape, 1, "NETSCAPE2.0 must appear exactly once");

    let single_total_ms: u64 = single_delays.iter().sum();
    let par_total_ms: u64 = par_delays.iter().sum();
    assert_eq!(single_total_ms, 3000);
    assert_eq!(par_total_ms, 3000);

    let mut min_ssim = 1.0_f64;
    let mut sum_ssim = 0.0_f64;
    let mut samples = 0usize;
    for t_ms in (0..3000u64).step_by(33) {
        let s = compute_luma_ssim(
            sample_frame_at_ms(&single_imgs, &single_delays, t_ms),
            sample_frame_at_ms(&par_imgs, &par_delays, t_ms),
        );
        min_ssim = min_ssim.min(s);
        sum_ssim += s;
        samples += 1;
    }
    let mean_ssim = sum_ssim / samples as f64;
    assert!(mean_ssim >= 0.985, "mean SSIM too low: {mean_ssim:.4}");
    assert!(min_ssim >= 0.96, "min SSIM too low: {min_ssim:.4}");

    for seam_ms in [967u64, 1000, 1033, 1967, 2000, 2033] {
        let seam_ssim = compute_luma_ssim(
            sample_frame_at_ms(&single_imgs, &single_delays, seam_ms),
            sample_frame_at_ms(&par_imgs, &par_delays, seam_ms),
        );
        assert!(
            seam_ssim >= 0.97,
            "seam frame at {seam_ms}ms had low SSIM {seam_ssim:.4}"
        );
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg, ffprobe, and a wgpu adapter"]
async fn parallel_static_holds_coalesce_frames_and_preserve_exact_duration() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("static_holds.cap");
    create_static_holds_project(&project, 320, 180, 30, 3);

    let single_path = dir.path().join("single.gif");
    let parallel_path = dir.path().join("parallel.gif");

    export_gif(&project, &single_path, 320, 180, 30, Some(1), |_| true)
        .await
        .unwrap();
    export_gif(&project, &parallel_path, 320, 180, 30, Some(3), |_| true)
        .await
        .unwrap();

    verify_ffmpeg_decode_clean(&single_path);
    verify_ffmpeg_decode_clean(&parallel_path);
    verify_ffprobe_metadata(&single_path, 320, 180, 3.0);
    verify_ffprobe_metadata(&parallel_path, 320, 180, 3.0);

    let (single_imgs, single_delays, single_netscape) = decode_frames_and_delays(&single_path);
    let (par_imgs, par_delays, par_netscape) = decode_frames_and_delays(&parallel_path);
    assert_eq!(single_netscape, 1);
    assert_eq!(par_netscape, 1);
    assert!(
        par_imgs.len() < 55,
        "expected coalesced frame count < 55, got {}",
        par_imgs.len()
    );
    assert_eq!(single_delays.iter().sum::<u64>(), 3000);
    assert_eq!(par_delays.iter().sum::<u64>(), 3000);

    for t_ms in (0..3000u64).step_by(50) {
        let ssim = compute_luma_ssim(
            sample_frame_at_ms(&single_imgs, &single_delays, t_ms),
            sample_frame_at_ms(&par_imgs, &par_delays, t_ms),
        );
        assert!(
            ssim >= 0.97,
            "static-hold SSIM at {t_ms}ms too low: {ssim:.4}"
        );
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg, ffprobe, and a wgpu adapter"]
async fn parallel_gif_preserves_realtime_duration_at_15_30_and_60_fps() {
    let dir = tempfile::tempdir().unwrap();
    for (fps, duration_secs, chunks) in [(15u32, 4u32, 2usize), (30, 3, 3), (60, 2, 4)] {
        let project = dir.path().join(format!("fps_{fps}.cap"));
        create_dense_motion_project(&project, 160, 90, fps, duration_secs);

        let single_path = dir.path().join(format!("single_{fps}.gif"));
        let parallel_path = dir.path().join(format!("parallel_{fps}.gif"));

        export_gif(&project, &single_path, 160, 90, fps, Some(1), |_| true)
            .await
            .unwrap();
        export_gif(&project, &parallel_path, 160, 90, fps, Some(chunks), |_| {
            true
        })
        .await
        .unwrap();

        verify_ffmpeg_decode_clean(&single_path);
        verify_ffmpeg_decode_clean(&parallel_path);
        verify_ffprobe_metadata(&single_path, 160, 90, f64::from(duration_secs));
        verify_ffprobe_metadata(&parallel_path, 160, 90, f64::from(duration_secs));

        let (_, single_delays, _) = decode_frames_and_delays(&single_path);
        let (_, par_delays, par_netscape) = decode_frames_and_delays(&parallel_path);
        assert_eq!(par_netscape, 1);
        let expected_ms = u64::from(duration_secs) * 1000;
        let single_ms: u64 = single_delays.iter().sum();
        let par_ms: u64 = par_delays.iter().sum();
        assert!(
            single_ms.abs_diff(expected_ms) <= 20,
            "single {fps}fps duration {single_ms}ms vs {expected_ms}ms"
        );
        assert!(
            par_ms.abs_diff(expected_ms) <= 20,
            "parallel {fps}fps duration {par_ms}ms vs {expected_ms}ms"
        );
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn parallel_gif_cancellation_preserves_previous_file_and_leaves_no_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("cancel.cap");
    create_dense_motion_project(&project, 160, 90, 30, 3);

    let output = dir.path().join("export.gif");
    fs::write(&output, b"previous").unwrap();

    let err = export_gif(&project, &output, 160, 90, 30, Some(3), |frame| frame < 10)
        .await
        .unwrap_err();
    assert_eq!(err, "Export cancelled");
    assert_eq!(fs::read(&output).unwrap(), b"previous");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);

    let cancel = Arc::new(AtomicBool::new(false));
    let base = Box::pin(
        ExporterBase::builder(project)
            .with_config(ProjectConfiguration::default())
            .with_output_path(output.clone())
            .build_video_only_with_cancellation(cancel.clone()),
    )
    .await
    .unwrap();
    let settings = GifExportSettings {
        fps: 30,
        resolution_base: XY::new(160, 90),
        quality: None,
    };
    let total = base.total_frames(settings.fps);
    let err = Box::pin(settings.export_with_chunks(base, Some(3), move |frame| {
        if frame + 1 == total {
            cancel.store(true, Ordering::Relaxed);
        }
        true
    }))
    .await
    .unwrap_err();
    assert_eq!(err, "Export cancelled");
    assert_eq!(fs::read(&output).unwrap(), b"previous");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}
