use cap_enc_gif::{GifEncoderWrapper, GifQuality};
use cap_export::{ExporterBase, gif::GifExportSettings};
use cap_project::{ProjectConfiguration, XY};
use cap_rendering::{ProjectUniforms, RenderSegment, RenderedFrame};
use image::AnimationDecoder;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Instant,
};

#[cfg(unix)]
fn cpu_time_secs() -> (f64, f64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: valid pointer to rusage struct for RUSAGE_SELF.
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    if rc != 0 {
        return (0.0, 0.0);
    }
    // SAFETY: getrusage succeeded and initialized usage.
    let u = unsafe { usage.assume_init() };
    let user = u.ru_utime.tv_sec as f64 + (u.ru_utime.tv_usec as f64) * 1e-6;
    let sys = u.ru_stime.tv_sec as f64 + (u.ru_stime.tv_usec as f64) * 1e-6;
    (user, sys)
}

#[cfg(not(unix))]
fn cpu_time_secs() -> (f64, f64) {
    (0.0, 0.0)
}

fn create_dense_1080p_project(path: &Path) {
    if path.join("display.mp4").exists() {
        return;
    }
    fs::create_dir_all(path).unwrap();
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1920x1080:rate=30:duration=10",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ffmpeg dense fixture failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "GIF Benchmark Dense 1080p 10s",
            "display": { "path": "display.mp4", "fps": 30 }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn create_static60_1080p_project(path: &Path) {
    if path.join("display.mp4").exists() {
        return;
    }
    fs::create_dir_all(path).unwrap();
    let mut concat_list = String::new();
    for sec in 0..10u32 {
        let active_part = path.join(format!("_act_{sec}.mp4"));
        let static_part = path.join(format!("_sta_{sec}.mp4"));
        let hold_png = path.join(format!("_hold_{sec}.png"));

        let filter = format!(
            "testsrc2=size=1920x1080:rate=30:duration=0.4,hue=h={}",
            sec * 37
        );
        let out = Command::new("ffmpeg")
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
                "-crf",
                "18",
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
            .args(["-v", "error", "-y", "-loop", "1", "-framerate", "30", "-i"])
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
    for sec in 0..10u32 {
        let _ = fs::remove_file(path.join(format!("_act_{sec}.mp4")));
        let _ = fs::remove_file(path.join(format!("_sta_{sec}.mp4")));
    }

    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "GIF Benchmark Static60 1080p 10s",
            "display": { "path": "display.mp4", "fps": 30 }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn create_ui_dense_1080p_project(path: &Path) {
    if path.join("display.mp4").exists() {
        return;
    }
    fs::create_dir_all(path).unwrap();
    let ui_png = path.join("_ui_tall.png");
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=#1e1e2e:s=1920x2160:d=1,\
             drawbox=x=0:y=0:w=280:h=2160:color=#181825:t=fill,\
             drawbox=x=320:y=40:w=1540:h=120:color=#313244:t=fill,\
             drawbox=x=320:y=200:w=1100:h=40:color=#89b4fa:t=fill,\
             drawbox=x=320:y=260:w=1400:h=24:color=#cdd6f4:t=fill,\
             drawbox=x=320:y=300:w=900:h=24:color=#a6e3a1:t=fill,\
             drawbox=x=320:y=340:w=1250:h=24:color=#f9e2af:t=fill,\
             drawbox=x=320:y=400:w=1540:h=260:color=#262637:t=fill,\
             drawbox=x=360:y=440:w=600:h=28:color=#cba6f7:t=fill,\
             drawbox=x=360:y=490:w=1300:h=20:color=#bac2de:t=fill,\
             drawbox=x=360:y=530:w=1100:h=20:color=#94e2d5:t=fill,\
             drawbox=x=360:y=570:w=980:h=20:color=#f38ba8:t=fill,\
             drawbox=x=320:y=720:w=1540:h=300:color=#313244:t=fill,\
             drawbox=x=360:y=760:w=800:h=32:color=#fab387:t=fill,\
             drawbox=x=360:y=820:w=1380:h=22:color=#cdd6f4:t=fill,\
             drawbox=x=360:y=860:w=1220:h=22:color=#89dceb:t=fill,\
             drawbox=x=360:y=900:w=1050:h=22:color=#a6e3a1:t=fill,\
             drawbox=x=320:y=1080:w=1540:h=1000:color=#242436:t=fill,\
             drawgrid=x=320:y=0:w=160:h=48:thickness=2:color=#45475a@0.5",
            "-frames:v",
            "1",
        ])
        .arg(&ui_png)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-loop", "1", "-framerate", "30", "-i"])
        .arg(&ui_png)
        .args([
            "-t",
            "10",
            "-vf",
            "crop=1920:1080:0:'min(1080,floor(n*3.6))'",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_file(&ui_png);
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "GIF Benchmark UI Scroll 1080p 10s",
            "display": { "path": "display.mp4", "fps": 30 }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn create_ui_static60_1080p_project(path: &Path) {
    if path.join("display.mp4").exists() {
        return;
    }
    fs::create_dir_all(path).unwrap();
    let ui_png = path.join("_ui_tall.png");
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=#1e1e2e:s=1920x2160:d=1,\
             drawbox=x=0:y=0:w=280:h=2160:color=#181825:t=fill,\
             drawbox=x=320:y=40:w=1540:h=120:color=#313244:t=fill,\
             drawbox=x=320:y=200:w=1100:h=40:color=#89b4fa:t=fill,\
             drawbox=x=320:y=260:w=1400:h=24:color=#cdd6f4:t=fill,\
             drawbox=x=320:y=300:w=900:h=24:color=#a6e3a1:t=fill,\
             drawbox=x=320:y=340:w=1250:h=24:color=#f9e2af:t=fill,\
             drawbox=x=320:y=400:w=1540:h=260:color=#262637:t=fill,\
             drawbox=x=360:y=440:w=600:h=28:color=#cba6f7:t=fill,\
             drawbox=x=360:y=490:w=1300:h=20:color=#bac2de:t=fill,\
             drawbox=x=360:y=530:w=1100:h=20:color=#94e2d5:t=fill,\
             drawbox=x=360:y=570:w=980:h=20:color=#f38ba8:t=fill,\
             drawbox=x=320:y=720:w=1540:h=300:color=#313244:t=fill,\
             drawbox=x=360:y=760:w=800:h=32:color=#fab387:t=fill,\
             drawbox=x=360:y=820:w=1380:h=22:color=#cdd6f4:t=fill,\
             drawbox=x=360:y=860:w=1220:h=22:color=#89dceb:t=fill,\
             drawbox=x=360:y=900:w=1050:h=22:color=#a6e3a1:t=fill,\
             drawbox=x=320:y=1080:w=1540:h=1000:color=#242436:t=fill,\
             drawgrid=x=320:y=0:w=160:h=48:thickness=2:color=#45475a@0.5",
            "-frames:v",
            "1",
        ])
        .arg(&ui_png)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-loop", "1", "-framerate", "30", "-i"])
        .arg(&ui_png)
        .args([
            "-t",
            "10",
            "-vf",
            "crop=1920:1080:0:'min(1080,floor(n/30)*108+min(mod(n,30),12)*9)'",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_file(&ui_png);
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "GIF Benchmark UI Static60 1080p 10s",
            "display": { "path": "display.mp4", "fps": 30 }
        }))
        .unwrap(),
    )
    .unwrap();
}

struct RunStats {
    wall: f64,
    user: f64,
    sys: f64,
}

async fn run_baseline_no_coalesce(project: &Path, output: &Path, fps: u32) -> RunStats {
    let config = ProjectConfiguration::default();
    let recording_meta = cap_project::RecordingMeta::load_for_project(project).unwrap();
    let studio_meta = recording_meta.studio_meta().unwrap().clone();
    let project_buf = project.to_path_buf();
    let recordings =
        Arc::new(cap_rendering::ProjectRecordingsMeta::new(&project_buf, &studio_meta).unwrap());
    let mut project_config = config;
    cap_export::synthesize_default_timeline(&mut project_config, &recordings);
    let render_constants = Arc::new(
        cap_rendering::RenderVideoConstants::new(
            &recordings.segments,
            recording_meta.clone(),
            studio_meta.clone(),
        )
        .await
        .unwrap(),
    );
    let segments = cap_editor::create_segments_without_audio(&recording_meta, &studio_meta, false)
        .await
        .unwrap();
    for seg in &segments {
        seg.decoders.prefer_sequential_access();
    }

    let resolution_base = XY::new(1920, 1080);
    let output_size = ProjectUniforms::get_output_size(
        &render_constants.options,
        &project_config,
        resolution_base,
    );

    let (u0, s0) = cpu_time_secs();
    let start = Instant::now();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(RenderedFrame, u32)>(4);
    let out_path = output.to_path_buf();
    let encoder_task = tokio::task::spawn_blocking(move || {
        let mut enc = GifEncoderWrapper::new_with_quality(
            &out_path,
            output_size.0,
            output_size.1,
            fps,
            GifQuality::default(),
        )
        .unwrap();
        enc.set_coalesce_duplicates(false);
        while let Some((frame, _)) = rx.blocking_recv() {
            match Arc::try_unwrap(frame.data) {
                Ok(data) => enc
                    .add_frame_owned(data, frame.padded_bytes_per_row as usize)
                    .unwrap(),
                Err(shared) => enc
                    .add_frame(&shared, frame.padded_bytes_per_row as usize)
                    .unwrap(),
            }
        }
        enc.finish().unwrap();
    });

    let render_segments = segments
        .iter()
        .map(|s| RenderSegment {
            cursor: s.cursor.clone(),
            hover_changes: s.hover_changes.clone(),
            keyboard: s.keyboard.clone(),
            decoders: s.decoders.clone(),
            render_display: true,
        })
        .collect();

    let render_task = cap_rendering::render_video_to_channel(
        &render_constants,
        &project_config,
        tx,
        &recording_meta,
        &studio_meta,
        render_segments,
        fps,
        resolution_base,
        &recordings,
        None,
        true,
    );

    let (enc_res, ren_res) = tokio::join!(encoder_task, render_task);
    enc_res.unwrap();
    ren_res.unwrap();
    let wall = start.elapsed().as_secs_f64();
    let (u1, s1) = cpu_time_secs();
    RunStats {
        wall,
        user: u1 - u0,
        sys: s1 - s0,
    }
}

async fn run_export_chunks(
    project: &Path,
    output: &Path,
    fps: u32,
    chunks: Option<usize>,
) -> RunStats {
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
        resolution_base: XY::new(1920, 1080),
        quality: None,
    };
    let (u0, s0) = cpu_time_secs();
    let start = Instant::now();
    Box::pin(settings.export_with_chunks(base, chunks, |_| true))
        .await
        .unwrap();
    let wall = start.elapsed().as_secs_f64();
    let (u1, s1) = cpu_time_secs();
    RunStats {
        wall,
        user: u1 - u0,
        sys: s1 - s0,
    }
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    }
}

fn verify_and_measure_ssim(baseline: &Path, candidate: &Path) -> (f64, f64, f64, u64, u64) {
    for p in [baseline, candidate] {
        let check = Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(p)
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        assert!(
            check.status.success() && check.stderr.is_empty(),
            "ffmpeg decode failed for {}: {}",
            p.display(),
            String::from_utf8_lossy(&check.stderr)
        );
    }

    let probe_dur = |p: &Path| -> f64 {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "csv=p=0",
            ])
            .arg(p)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    };
    let dur_base = probe_dur(baseline);
    let dur_cand = probe_dur(candidate);

    let size_base = fs::metadata(baseline).unwrap().len();
    let size_cand = fs::metadata(candidate).unwrap().len();

    let ssim_out = Command::new("ffmpeg")
        .args(["-v", "info", "-i"])
        .arg(baseline)
        .args(["-i"])
        .arg(candidate)
        .args([
            "-lavfi",
            "[0:v]fps=30,format=yuv420p[a];[1:v]fps=30,format=yuv420p[b];[a][b]ssim",
            "-f",
            "null",
            "-",
        ])
        .output()
        .unwrap();
    assert!(ssim_out.status.success());
    let stderr = String::from_utf8_lossy(&ssim_out.stderr);
    let ssim_all = stderr
        .lines()
        .rev()
        .find(|line| line.contains("All:"))
        .and_then(|line| {
            let after = line.split("All:").nth(1)?;
            after.split_whitespace().next()?.parse::<f64>().ok()
        })
        .unwrap_or(0.0);

    let bytes = fs::read(candidate).unwrap();
    let netscape = bytes.windows(11).filter(|w| *w == b"NETSCAPE2.0").count();
    assert_eq!(netscape, 1, "expected exactly 1 NETSCAPE2.0 extension");
    let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&bytes)).unwrap();
    let frames = dec.into_frames().collect_frames().unwrap();
    assert!(!frames.is_empty());

    (ssim_all, dur_base, dur_cand, size_base, size_cand)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("bench");
    let tempdir = tempfile::tempdir().unwrap();
    let workdir = tempdir.path();
    let dense_proj = workdir.join("dense_1080p_10s.cap");
    let static_proj = workdir.join("static60_1080p_10s.cap");
    let ui_dense_proj = workdir.join("ui_dense_1080p_10s.cap");
    let ui_static_proj = workdir.join("ui_static60_1080p_10s.cap");
    create_dense_1080p_project(&dense_proj);
    create_static60_1080p_project(&static_proj);
    create_ui_dense_1080p_project(&ui_dense_proj);
    create_ui_static60_1080p_project(&ui_static_proj);

    if mode == "diag" {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("cap_export=debug,cap_rendering=info")
            .try_init();
        for k in [1usize, 2, 3, 4] {
            for r in 0..3 {
                let out = workdir.join(format!("diag_dense_k{k}_{r}.gif"));
                let st = run_export_chunks(&dense_proj, &out, 30, Some(k)).await;
                println!(
                    "DIAG dense K={k} r={}: wall={:.3}s user={:.2}s sys={:.2}s eff_cores={:.1}x",
                    r + 1,
                    st.wall,
                    st.user,
                    st.sys,
                    (st.user + st.sys) / st.wall
                );
            }
        }
        return;
    }

    if mode == "cpu" {
        for (name, proj) in [
            ("dense", &dense_proj),
            ("static60", &static_proj),
            ("ui_dense", &ui_dense_proj),
            ("ui_st60", &ui_static_proj),
        ] {
            let out = workdir.join(format!("cpu_{name}_base.gif"));
            let b = run_baseline_no_coalesce(proj, &out, 30).await;
            println!(
                "{name:8} baseline(no-coal) : wall={:.3}s  user={:.2}s  sys={:.2}s  eff_cores={:.1}x",
                b.wall,
                b.user,
                b.sys,
                (b.user + b.sys) / b.wall
            );
            for k in [1usize, 2, 3, 4] {
                let out = workdir.join(format!("cpu_{name}_k{k}.gif"));
                let r = run_export_chunks(proj, &out, 30, Some(k)).await;
                println!(
                    "{name:8} K={k}               : wall={:.3}s  user={:.2}s  sys={:.2}s  eff_cores={:.1}x  speedup={:.2}x",
                    r.wall,
                    r.user,
                    r.sys,
                    (r.user + r.sys) / r.wall,
                    b.wall / r.wall
                );
            }
        }
        return;
    }

    if mode == "bench" {
        let rounds = args
            .get(2)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(5);
        println!("=== INTERLEAVED BENCHMARKS ({rounds} rounds, 10s 1080p 30fps) ===");

        let base_dense: PathBuf = workdir.join("dense_base.gif");
        let par_dense: PathBuf = workdir.join("dense_par.gif");
        let mut dense_base_times = Vec::with_capacity(rounds);
        let mut dense_par_times = Vec::with_capacity(rounds);
        for r in 0..rounds {
            let (tb, tp) = if r % 2 == 0 {
                let tb = run_baseline_no_coalesce(&dense_proj, &base_dense, 30)
                    .await
                    .wall;
                let tp = run_export_chunks(&dense_proj, &par_dense, 30, None)
                    .await
                    .wall;
                (tb, tp)
            } else {
                let tp = run_export_chunks(&dense_proj, &par_dense, 30, None)
                    .await
                    .wall;
                let tb = run_baseline_no_coalesce(&dense_proj, &base_dense, 30)
                    .await
                    .wall;
                (tb, tp)
            };
            println!(
                "  [dense round {}] baseline={tb:.3}s  turbo={tp:.3}s  speedup={:.2}x",
                r + 1,
                tb / tp
            );
            dense_base_times.push(tb);
            dense_par_times.push(tp);
        }
        let dense_base_med = median(dense_base_times);
        let dense_par_med = median(dense_par_times);
        let (ssim, dur_b, dur_p, sz_b, sz_p) = verify_and_measure_ssim(&base_dense, &par_dense);
        println!(
            "  => DENSE MEDIAN: baseline={dense_base_med:.3}s  turbo={dense_par_med:.3}s  speedup={:.2}x | SSIM={ssim:.4} | dur={dur_b:.2}s->{dur_p:.2}s | size={:.2}MB->{:.2}MB",
            dense_base_med / dense_par_med,
            sz_b as f64 / (1024.0 * 1024.0),
            sz_p as f64 / (1024.0 * 1024.0)
        );

        let base_static: PathBuf = workdir.join("static_base.gif");
        let coal_static: PathBuf = workdir.join("static_coal_k1.gif");
        let par_static: PathBuf = workdir.join("static_par.gif");
        let mut st_base_times = Vec::with_capacity(rounds);
        let mut st_coal_times = Vec::with_capacity(rounds);
        let mut st_par_times = Vec::with_capacity(rounds);
        for r in 0..rounds {
            let (tb, tc, tp) = if r % 2 == 0 {
                let tb = run_baseline_no_coalesce(&static_proj, &base_static, 30)
                    .await
                    .wall;
                let tc = run_export_chunks(&static_proj, &coal_static, 30, Some(1))
                    .await
                    .wall;
                let tp = run_export_chunks(&static_proj, &par_static, 30, None)
                    .await
                    .wall;
                (tb, tc, tp)
            } else {
                let tp = run_export_chunks(&static_proj, &par_static, 30, None)
                    .await
                    .wall;
                let tc = run_export_chunks(&static_proj, &coal_static, 30, Some(1))
                    .await
                    .wall;
                let tb = run_baseline_no_coalesce(&static_proj, &base_static, 30)
                    .await
                    .wall;
                (tb, tc, tp)
            };
            println!(
                "  [static60 round {}] baseline={tb:.3}s  coalesce_k1={tc:.3}s ({:.2}x)  turbo={tp:.3}s ({:.2}x)",
                r + 1,
                tb / tc,
                tb / tp
            );
            st_base_times.push(tb);
            st_coal_times.push(tc);
            st_par_times.push(tp);
        }
        let st_base_med = median(st_base_times);
        let st_coal_med = median(st_coal_times);
        let st_par_med = median(st_par_times);
        let (ssim, dur_b, dur_p, sz_b, sz_p) = verify_and_measure_ssim(&base_static, &par_static);
        println!(
            "  => STATIC60 MEDIAN: baseline={st_base_med:.3}s  coalesce_k1={st_coal_med:.3}s ({:.2}x)  turbo={st_par_med:.3}s ({:.2}x) | SSIM={ssim:.4} | dur={dur_b:.2}s->{dur_p:.2}s | size={:.2}MB->{:.2}MB",
            st_base_med / st_coal_med,
            st_base_med / st_par_med,
            sz_b as f64 / (1024.0 * 1024.0),
            sz_p as f64 / (1024.0 * 1024.0)
        );

        let base_ui_st: PathBuf = workdir.join("ui_static_base.gif");
        let coal_ui_st: PathBuf = workdir.join("ui_static_coal_k1.gif");
        let par_ui_st: PathBuf = workdir.join("ui_static_par.gif");
        let mut ui_base_times = Vec::with_capacity(rounds);
        let mut ui_coal_times = Vec::with_capacity(rounds);
        let mut ui_par_times = Vec::with_capacity(rounds);
        for r in 0..rounds {
            let (tb, tc, tp) = if r % 2 == 0 {
                let tb = run_baseline_no_coalesce(&ui_static_proj, &base_ui_st, 30)
                    .await
                    .wall;
                let tc = run_export_chunks(&ui_static_proj, &coal_ui_st, 30, Some(1))
                    .await
                    .wall;
                let tp = run_export_chunks(&ui_static_proj, &par_ui_st, 30, None)
                    .await
                    .wall;
                (tb, tc, tp)
            } else {
                let tp = run_export_chunks(&ui_static_proj, &par_ui_st, 30, None)
                    .await
                    .wall;
                let tc = run_export_chunks(&ui_static_proj, &coal_ui_st, 30, Some(1))
                    .await
                    .wall;
                let tb = run_baseline_no_coalesce(&ui_static_proj, &base_ui_st, 30)
                    .await
                    .wall;
                (tb, tc, tp)
            };
            println!(
                "  [ui_static60 round {}] baseline={tb:.3}s  coalesce_k1={tc:.3}s ({:.2}x)  turbo={tp:.3}s ({:.2}x)",
                r + 1,
                tb / tc,
                tb / tp
            );
            ui_base_times.push(tb);
            ui_coal_times.push(tc);
            ui_par_times.push(tp);
        }
        let ui_base_med = median(ui_base_times);
        let ui_coal_med = median(ui_coal_times);
        let ui_par_med = median(ui_par_times);
        let (ssim, dur_b, dur_p, sz_b, sz_p) = verify_and_measure_ssim(&base_ui_st, &par_ui_st);
        println!(
            "  => UI_STATIC60 MEDIAN: baseline={ui_base_med:.3}s  coalesce_k1={ui_coal_med:.3}s ({:.2}x)  turbo={ui_par_med:.3}s ({:.2}x) | SSIM={ssim:.4} | dur={dur_b:.2}s->{dur_p:.2}s | size={:.2}MB->{:.2}MB",
            ui_base_med / ui_coal_med,
            ui_base_med / ui_par_med,
            sz_b as f64 / (1024.0 * 1024.0),
            sz_p as f64 / (1024.0 * 1024.0)
        );
    }
}
